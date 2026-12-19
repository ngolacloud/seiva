//! The guarded outbound client (ADR 0045, F3 — the pinned dial).
//!
//! The crate could already answer every question about a destination and dial
//! none of them. `check_url_resolved` returned the addresses it had approved and
//! **nothing called it**, because the one caller with an outbound surface — the
//! webhook sender — hands a *hostname* to `reqwest` and lets `reqwest` resolve
//! it. Approving an address and then letting the client resolve the name again
//! is the gap ADR 0045 names by its own name: between the two lookups, a
//! one-second TTL served by a nameserver the attacker controls answers
//! `93.184.216.34` to the check and `127.0.0.1` to the connect. **DNS
//! rebinding.**
//!
//! The fix is to stop asking twice, and `reqwest` has the hook for it:
//! `ClientBuilder::dns_resolver` replaces the resolver the connector uses. So
//! the guard does not run *before* the dial and hope — it **is** the resolution
//! the dial uses. Every connection the client opens, every redirect hop it would
//! follow and every reconnect its pool makes asks [`GuardedResolver`], and there
//! is no second, unchecked lookup to rebind in.
//!
//! # What this closes, and the two holes it does not
//!
//! Both are measured by this crate's own tests rather than reasoned about, and
//! both are written here because a guard whose gaps are undocumented is a guard
//! someone will trust further than it goes.
//!
//! **An IP literal never reaches the resolver.** `https://10.0.0.5/` has no name
//! to look up, so the connector builds the address directly and the custom
//! resolver is never asked — measured, with a recording double, against a raw
//! `reqwest::Client`. A client that only guarded its resolver would therefore
//! dial any address somebody wrote as a literal. That is why
//! [`GuardedClient::request`] runs [`EgressPolicy::check_url`] before the URL
//! reaches `reqwest` at all: the literal is refused by the entry point, and the
//! name is refused by the resolver. Two doors, because the destination arrives
//! through two.
//!
//! **`ClientBuilder::resolve` overrides sit on top of a custom resolver.** A
//! caller that builds its own `reqwest::Client` with `resolve("example.com",
//! addr)` pins an address this guard never saw. Nothing here can prevent that;
//! what this crate can do is not hand out the inner client, so the supported
//! path has no such hatch, and say plainly that an unsupported one exists.
//!
//! # What it does not do yet
//!
//! Redirects are **off**, not re-validated: `Policy::none()`. ADR 0045 asks for
//! a manual loop that re-runs the whole check on each hop and bounds the count;
//! until that exists, refusing a `302` is the safe half of it, and it is the
//! same posture the webhook sender already takes. The per-host circuit breaker
//! is likewise a later slice; the delivery engine's own per-**endpoint** breaker
//! is unaffected by any of this.

use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use reqwest::dns::{Addrs, Name, Resolve, Resolving};
use reqwest::{Method, RequestBuilder};

use crate::resolve::{check_host_resolved, HostResolver};
use crate::{EgressError, EgressPolicy};

/// Connect timeout of a client this module builds.
///
/// A destination that does not complete a handshake holds a worker for as long
/// as the socket does, which is ADR 0012's argument pointed outbound.
pub const DEFAULT_CONNECT_TIMEOUT: Duration = Duration::from_secs(5);

/// Read timeout of a client this module builds.
///
/// Ten seconds because that is the per-POST budget the webhook delivery engine
/// already runs on (`DeliveryConfig::post_timeout`), and an outbound guard that
/// disagreed with the one engine using it would be two policies.
pub const DEFAULT_READ_TIMEOUT: Duration = Duration::from_secs(10);

/// Why a guarded client could not be built.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum ClientError {
    /// `reqwest` refused the configuration — a TLS backend that will not
    /// initialise, most often.
    #[error("the outbound client could not be built: {0}")]
    Build(#[source] reqwest::Error),
}

/// The resolver `reqwest` asks, which asks the policy.
///
/// It applies **both** halves of the check to a name, in the order the rest of
/// this crate applies them: [`EgressPolicy::check_host`] to the name as written
/// — the denylist, the allowlist, the `localhost` rule — and then
/// [`check_host_resolved`] to every address the lookup answers with. One bad
/// address refuses the whole name, in either order, for the reason the
/// `resolve` module gives.
///
/// Cheap to clone: the policy is small and the resolver is behind an `Arc`.
#[derive(Clone)]
pub struct GuardedResolver {
    policy: EgressPolicy,
    resolver: Arc<dyn HostResolver>,
}

impl std::fmt::Debug for GuardedResolver {
    /// Hand-written because `dyn HostResolver` is not `Debug`, and requiring it
    /// would put a bound on every adapter for the sake of a derive.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("GuardedResolver")
            .field("policy", &self.policy)
            .finish_non_exhaustive()
    }
}

impl GuardedResolver {
    /// A resolver over this policy and this lookup.
    #[must_use]
    pub fn new(policy: EgressPolicy, resolver: Arc<dyn HostResolver>) -> Self {
        Self { policy, resolver }
    }

    /// The decision, with `reqwest` out of the way.
    ///
    /// Public because the answer `reqwest` gets is a boxed error inside a
    /// connect failure, and a test — or an operator's diagnostic — needs the
    /// typed refusal. The client calls this; so can anything else that wants the
    /// addresses a name is allowed to resolve to.
    ///
    /// # Errors
    ///
    /// Whatever [`EgressPolicy::check_host`] returns for the name, or whatever
    /// [`check_host_resolved`] returns for its addresses.
    pub async fn addresses(&self, host: &str) -> Result<Vec<std::net::IpAddr>, EgressError> {
        self.policy.check_host(host)?;
        check_host_resolved(&self.policy, host, &*self.resolver).await
    }

    /// The policy this resolver applies.
    #[must_use]
    pub fn policy(&self) -> &EgressPolicy {
        &self.policy
    }
}

impl Resolve for GuardedResolver {
    fn resolve(&self, name: Name) -> Resolving {
        let this = self.clone();
        Box::pin(async move {
            let addresses = this.addresses(name.as_str()).await?;
            // Port 0: `reqwest`'s connector puts the request's own port on every
            // address it gets back, so a resolver that invented one would have
            // it overwritten. This is what `reqwest`'s own hickory resolver
            // does, and doing it differently is how a resolver looks correct and
            // dials port 0.
            let addrs: Addrs = Box::new(
                addresses
                    .into_iter()
                    .map(|ip| SocketAddr::new(ip, 0))
                    .collect::<Vec<_>>()
                    .into_iter(),
            );
            Ok(addrs)
        })
    }
}

/// A `reqwest` client whose every dial goes through the egress policy.
///
/// Built by [`GuardedClient::builder`]. The inner `reqwest::Client` is **not**
/// handed out: see the module documentation on why the supported path has no
/// escape hatch.
#[derive(Clone, Debug)]
pub struct GuardedClient {
    client: reqwest::Client,
    policy: EgressPolicy,
}

impl GuardedClient {
    /// Start building a client over this policy and this lookup.
    #[must_use]
    pub fn builder(policy: EgressPolicy, resolver: Arc<dyn HostResolver>) -> GuardedClientBuilder {
        GuardedClientBuilder {
            resolver: GuardedResolver::new(policy, resolver),
            connect_timeout: DEFAULT_CONNECT_TIMEOUT,
            read_timeout: DEFAULT_READ_TIMEOUT,
        }
    }

    /// Begin a request, once the policy has approved the URL.
    ///
    /// This is the entry point the module documentation calls the second door:
    /// it runs [`EgressPolicy::check_url`], which is the only check that sees the
    /// **scheme** and the only one that sees an **IP literal**, because a literal
    /// never reaches the resolver.
    ///
    /// # Errors
    ///
    /// Whatever [`EgressPolicy::check_url`] returns. Nothing is sent when it
    /// returns an error — the `RequestBuilder` is not even constructed.
    pub fn request(&self, method: Method, url: &str) -> Result<RequestBuilder, EgressError> {
        self.policy.check_url(url)?;
        Ok(self.client.request(method, url))
    }

    /// [`GuardedClient::request`] with `GET`.
    ///
    /// # Errors
    ///
    /// As [`GuardedClient::request`].
    pub fn get(&self, url: &str) -> Result<RequestBuilder, EgressError> {
        self.request(Method::GET, url)
    }

    /// [`GuardedClient::request`] with `POST`.
    ///
    /// # Errors
    ///
    /// As [`GuardedClient::request`].
    pub fn post(&self, url: &str) -> Result<RequestBuilder, EgressError> {
        self.request(Method::POST, url)
    }

    /// The policy this client enforces.
    #[must_use]
    pub fn policy(&self) -> &EgressPolicy {
        &self.policy
    }
}

/// Builder for [`GuardedClient`].
///
/// The three things a caller may change are the two timeouts. The resolver, the
/// redirect policy and the fact that the policy is consulted are **not**
/// configurable: they are the guard.
#[derive(Clone, Debug)]
pub struct GuardedClientBuilder {
    resolver: GuardedResolver,
    connect_timeout: Duration,
    read_timeout: Duration,
}

impl GuardedClientBuilder {
    /// How long a handshake may take. Default [`DEFAULT_CONNECT_TIMEOUT`].
    #[must_use]
    pub fn connect_timeout(mut self, timeout: Duration) -> Self {
        self.connect_timeout = timeout;
        self
    }

    /// How long a read may stall. Default [`DEFAULT_READ_TIMEOUT`].
    #[must_use]
    pub fn read_timeout(mut self, timeout: Duration) -> Self {
        self.read_timeout = timeout;
        self
    }

    /// Build it.
    ///
    /// # Errors
    ///
    /// [`ClientError::Build`] if `reqwest` refuses the configuration.
    pub fn build(self) -> Result<GuardedClient, ClientError> {
        let policy = self.resolver.policy().clone();
        let client = reqwest::Client::builder()
            // THE line. Without it every other line here is decoration: the
            // connector would resolve the name itself, and the address this
            // crate approved would not be the address dialled.
            .dns_resolver(Arc::new(self.resolver))
            // Not re-validated, so not followed. See the module documentation.
            .redirect(reqwest::redirect::Policy::none())
            .connect_timeout(self.connect_timeout)
            .read_timeout(self.read_timeout)
            .build()
            .map_err(ClientError::Build)?;
        Ok(GuardedClient { client, policy })
    }
}
