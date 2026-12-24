//! Resolve-and-pin: close the half of the guard a name leaves open (ADR 0045).
//!
//! [`EgressPolicy::check_url`](crate::egress::EgressPolicy::check_url) reads the host as
//! written. For an IP literal that is the whole answer, and for a name it is
//! half of one: `internal.example.com` is not `localhost`, is on no deny list,
//! and resolves to `127.0.0.1`. The guard passes it, the client dials it, and
//! the loopback service answers. That gap is not a bug in `check_url` — a crate
//! with no resolver cannot see an address — but it is a gap, and this module is
//! what closes it.
//!
//! # Why *pin*, and not just *check*
//!
//! Checking the addresses and then dialling the name again is a guard with a
//! window in it. Between the two lookups the answer can change: a name whose
//! TTL is one second, served by a nameserver the attacker controls, answers
//! `1.2.3.4` to the check and `127.0.0.1` to the connect. The attack has a name
//! — DNS rebinding — and the only fix is to stop asking twice.
//! [`check_url_resolved`] therefore **returns the addresses it approved**, and a
//! caller dials one of those. The name is resolved once and never again.
//!
//! This module still opens no socket: it hands back `Vec<IpAddr>`, and the
//! transport that owns the connection does the dialling. A guard that also
//! dialled would be a client, and the client is a slice of its own.
//!
//! # One bad address refuses the whole name
//!
//! A name that resolves to `93.184.216.34` **and** `127.0.0.1` is refused
//! entirely. Picking the reachable address and dialling that would be worse than
//! useless: it tells an attacker that the first answer was filtered and that a
//! retry with only the bad one is worth trying, and it hands a caller a
//! connection to a host whose operator is telling us, in DNS, that it is partly
//! inside. There is no safe way to use half of a hostile answer.
//!
//! # What an empty answer means
//!
//! A name that resolves to nothing is [`EgressError::NoHost`]: there is no
//! address, so there is nothing to allow. That is deliberately **not**
//! `Blocked` — the distinction matters to a caller deciding whether to retry,
//! and a name with no records today may have one in a minute.

use std::net::IpAddr;

use async_trait::async_trait;

use crate::egress::{EgressError, EgressPolicy};

/// Why a host could not be resolved.
///
/// Opaque on purpose: the resolver's own error type would drag its crate into
/// every caller's public API, and the only thing a caller does with it is
/// decide whether to retry.
#[derive(Debug)]
#[non_exhaustive]
pub enum ResolveError {
    /// The lookup did not answer: a timeout, a `SERVFAIL`, no resolver.
    /// Another attempt could work.
    Unavailable(String),
    /// The lookup answered, and the answer was that the name does not exist.
    NotFound(String),
}

impl std::fmt::Display for ResolveError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ResolveError::Unavailable(why) => write!(f, "the lookup did not answer: {why}"),
            ResolveError::NotFound(host) => write!(f, "no such host: {host}"),
        }
    }
}

impl std::error::Error for ResolveError {}

/// Turns a host name into the addresses a client would dial.
///
/// Object-safe: a composition root binds `Arc<dyn HostResolver>` and swaps the
/// system resolver for a double without a rebuild.
#[async_trait]
pub trait HostResolver: Send + Sync {
    /// Every address `host` resolves to, in no guaranteed order.
    ///
    /// # Errors
    ///
    /// [`ResolveError`] when the lookup did not answer, or answered that the
    /// name does not exist. An empty `Vec` is **not** an error here — it is the
    /// answer "this name has no addresses", and [`check_url_resolved`] is what
    /// turns that into a refusal.
    async fn resolve(&self, host: &str) -> Result<Vec<IpAddr>, ResolveError>;
}

/// `check_url`, then resolve the host, then check **every** address.
///
/// Returns the approved addresses so the caller dials one of them rather than
/// resolving the name a second time. See the [module documentation](self) for
/// why that return value is the point of the function.
///
/// An IP literal is resolved by nobody: `check_url` already checked it against
/// the ranges, so this returns it unchanged and asks the resolver nothing. A
/// guard that re-resolved a literal would be asking DNS to confirm an address
/// it was handed.
///
/// # Errors
///
/// Whatever [`check_url`](EgressPolicy::check_url) returns, plus three answers
/// only a resolver can produce:
///
/// - [`EgressError::Blocked`] — at least one resolved address is in a refused
///   range. The error does not say which, and there is more than one address in
///   the general case.
/// - [`EgressError::NoHost`] — the name resolved, and to no address at all.
/// - [`EgressError::Unresolvable`] — the lookup did not answer, or answered that
///   the name does not exist. Apart from the other two because a caller
///   deciding whether to retry needs it apart: nothing was refused here.
pub async fn check_url_resolved(
    policy: &EgressPolicy,
    url: &str,
    resolver: &dyn HostResolver,
) -> Result<Vec<IpAddr>, EgressError> {
    policy.check_url(url)?;

    // `check_url` proved this parses and has a host, so neither arm below is
    // reachable with a bad URL; the parse is repeated rather than threaded out
    // of `check_url`, which would change a published signature for a parse that
    // costs nothing next to a DNS round trip.
    let parsed = url::Url::parse(url).map_err(|_| EgressError::Unparseable)?;
    let host = parsed.host().ok_or(EgressError::NoHost)?;

    match host {
        url::Host::Ipv4(v4) => Ok(vec![IpAddr::V4(v4)]),
        url::Host::Ipv6(v6) => Ok(vec![IpAddr::V6(v6)]),
        url::Host::Domain(name) => check_host_resolved(policy, name, resolver).await,
    }
}

/// Resolve a bare host and approve every address it answers with.
///
/// The address half of [`check_url_resolved`], for a caller that has a host and
/// no URL — the guarded client's resolver is one, because `reqwest` hands its
/// resolver a hostname and nothing else. It is the same function the URL check
/// runs, called from both, for the reason
/// [`EgressPolicy::check_host`](crate::egress::EgressPolicy::check_host) is the same
/// function `check_url` runs: a rule with two implementations is a rule with two
/// behaviours, and the one nobody reads is the one that is wrong.
///
/// It does **not** apply the host rules — `check_host` does that, and a caller
/// that has not run it has checked the name against nothing. The guarded client
/// runs both.
///
/// # Errors
///
/// [`EgressError::Unresolvable`] if the lookup did not answer,
/// [`EgressError::NoHost`] if it answered with no address at all, and whatever
/// [`EgressPolicy::check_ip`](crate::egress::EgressPolicy::check_ip) returns for the
/// first address it refuses — `Blocked`, `Denied` or `NotAllowed`.
pub async fn check_host_resolved(
    policy: &EgressPolicy,
    host: &str,
    resolver: &dyn HostResolver,
) -> Result<Vec<IpAddr>, EgressError> {
    let addresses = resolver
        .resolve(host)
        .await
        .map_err(|error| EgressError::Unresolvable(error.to_string()))?;
    if addresses.is_empty() {
        return Err(EgressError::NoHost);
    }
    // Every one, and not the first that passes: see the module documentation on
    // why half of a hostile answer is not usable.
    for address in &addresses {
        policy.check_ip(*address)?;
    }
    Ok(addresses)
}

/// The system resolver, through `tokio::net::lookup_host`.
///
/// Deliberately the system resolver and not a DNS library of our own: it
/// honours `/etc/hosts`, the search domains and whatever the deployment's
/// resolver is configured to do, which is what a client would have done anyway.
/// A guard that resolved differently from the client it guards is the bypass
/// this module's `url` choice already argues against.
///
/// `lookup_host` wants a port, so it is given `:0`. The port plays no part in
/// the answer and none of it reaches the caller: only the addresses do.
#[cfg(feature = "egress-resolve")]
#[derive(Clone, Copy, Debug, Default)]
pub struct SystemResolver;

#[cfg(feature = "egress-resolve")]
#[async_trait]
impl HostResolver for SystemResolver {
    async fn resolve(&self, host: &str) -> Result<Vec<IpAddr>, ResolveError> {
        // A host carrying a colon would make `host:0` ambiguous. `check_url`
        // has already turned an IPv6 literal into `Host::Ipv6`, so a name
        // reaching here with a colon in it is not a name.
        if host.contains(':') {
            return Err(ResolveError::NotFound(host.to_owned()));
        }
        match tokio::net::lookup_host((host, 0u16)).await {
            Ok(addresses) => Ok(addresses.map(|socket| socket.ip()).collect()),
            // `lookup_host` collapses "no such host" and "resolver unreachable"
            // into one `io::Error`, so this cannot tell them apart and says the
            // retryable thing. Naming the host would be the useful half, and it
            // is the half a caller already has.
            Err(error) => Err(ResolveError::Unavailable(error.to_string())),
        }
    }
}

/// What a [`StaticResolver`] was told to answer for one name.
#[cfg(feature = "testing")]
#[derive(Debug, Clone)]
enum Row {
    /// These addresses. An empty list is a legal answer: a name with no
    /// records.
    Addresses(Vec<IpAddr>),
    /// The lookup does not answer at all.
    Unavailable,
}

/// A resolver that answers from a table, for proving a product's own egress
/// decisions.
///
/// It lives in the crate rather than in each product's test tree because the
/// alternative is every adopter writing the same twenty lines, and because the
/// decisions worth proving — a name that resolves inside, a name that resolves
/// to nothing, a lookup that did not answer — are decisions about *this* crate's
/// behaviour, which is this module's to describe.
///
/// It is next to the port rather than in a `testing` module of its own: there is
/// one double, and a module holding one item is a directory entry pretending to
/// be a boundary.
///
/// A name the table does not carry answers
/// [`ResolveError::NotFound`] — the default is "this name does not exist", not
/// "this name is fine", because a double that silently approves the unexpected
/// is a double that hides the test you forgot to write.
///
/// Behind the `testing` feature, with `egress-resolve`. A production build
/// links none of it.
#[cfg(feature = "testing")]
#[derive(Debug, Default)]
pub struct StaticResolver {
    rows: std::collections::BTreeMap<String, Row>,
    asked: std::sync::Mutex<Vec<String>>,
}

#[cfg(feature = "testing")]
impl StaticResolver {
    /// A table that knows no names: every lookup is [`ResolveError::NotFound`].
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Answer `addresses` for `host`. An empty slice is the answer "this name
    /// has no addresses", which is not the same as not knowing the name.
    ///
    /// # Panics
    ///
    /// If any string in `addresses` is not an IP address. These are literals in
    /// a test, so a typo should stop the test rather than become a `NotFound`
    /// three assertions later.
    #[must_use]
    pub fn with(mut self, host: &str, addresses: &[&str]) -> Self {
        let parsed = addresses
            .iter()
            .map(|address| {
                address
                    .parse()
                    .unwrap_or_else(|_| panic!("`{address}` is not an IP address"))
            })
            .collect();
        self.rows
            .insert(normalise_host(host), Row::Addresses(parsed));
        self
    }

    /// Make the lookup for `host` fail the retryable way: a timeout, a
    /// `SERVFAIL`, a resolver that is not there.
    #[must_use]
    pub fn unavailable(mut self, host: &str) -> Self {
        self.rows.insert(normalise_host(host), Row::Unavailable);
        self
    }

    /// Every host this resolver was asked about, in order, including repeats.
    ///
    /// Proves the two things a count alone cannot: *which* name reached the
    /// resolver — the parser's reading of it, not the caller's spelling — and
    /// that a check which should cost no lookup cost none.
    ///
    /// # Panics
    ///
    /// If a previous caller panicked while holding the lock, which in a test
    /// means an assertion already failed.
    #[must_use]
    pub fn asked(&self) -> Vec<String> {
        self.asked
            .lock()
            .expect("the asked lock is poisoned")
            .clone()
    }
}

/// Lower-case, trailing dot removed — so a table written `EXAMPLE.COM.` still
/// matches the `example.com` the URL parser hands over.
#[cfg(feature = "testing")]
fn normalise_host(host: &str) -> String {
    host.trim_end_matches('.').to_ascii_lowercase()
}

#[cfg(feature = "testing")]
#[async_trait]
impl HostResolver for StaticResolver {
    async fn resolve(&self, host: &str) -> Result<Vec<IpAddr>, ResolveError> {
        self.asked
            .lock()
            .expect("the asked lock is poisoned")
            .push(host.to_owned());
        match self.rows.get(&normalise_host(host)) {
            Some(Row::Addresses(addresses)) => Ok(addresses.clone()),
            Some(Row::Unavailable) => Err(ResolveError::Unavailable(format!(
                "the table says {host} does not answer"
            ))),
            None => Err(ResolveError::NotFound(host.to_owned())),
        }
    }
}
