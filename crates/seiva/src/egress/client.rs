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
//! Both are measured by this module's own tests rather than reasoned about, and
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
//! what this module can do is not hand out the inner client, so the supported
//! path has no such hatch, and say plainly that an unsupported one exists.
//!
//! # Redirects and the breaker, which this paragraph used to deny
//!
//! Both have landed, and the wording here lagged them. `Policy::none()` is still
//! what the inner `reqwest::Client` is given (line below) — but that is now a
//! *decision*, not a gap: this module follows the chain itself, in `redirect.rs`,
//! so that every hop goes through the same two doors as the first one.
//! [`Redirects::UpTo`] follows a bounded chain and runs the whole policy over
//! each hop; [`Redirects::Never`] keeps the old posture for a caller that wants
//! a `3xx` handed back. One hop past the cap is [`SendError::TooManyRedirects`],
//! and a refused hop is [`SendError::Hop`], which names the destination rather
//! than reporting a transport error.
//!
//! The per-host circuit breaker is in `breaker.rs`: an open breaker is
//! [`SendError::BreakerOpen`], and nothing is dialled. The delivery engine's own
//! per-**endpoint** breaker is unaffected by any of this.

use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use reqwest::dns::{Addrs, Name, Resolve, Resolving};
use reqwest::header::{HeaderMap, HeaderName, HeaderValue};
use reqwest::{Method, RequestBuilder, Response};

use crate::resilience::BreakerConfig;

use crate::egress::breaker::Breakers;
use crate::egress::resolve::{check_host_resolved, HostResolver};
use crate::egress::{EgressError, EgressPolicy};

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

/// How many redirect hops a client this module builds will follow.
///
/// Three covers what a legitimate destination actually needs — an `http` to
/// `https` upgrade, a host to its canonical name, a path to its trailing-slash
/// form — and stops well short of a loop.
///
/// The cap lives here and not on [`EgressPolicy`], although ADR 0045's own text
/// put it on the policy: the policy says what a destination may **be** and the
/// client says **how** it is dialled, which is where the timeouts above already
/// are. The owner's decision (2026-12-19), and the ADR's text was corrected to
/// match rather than the other way round.
pub const DEFAULT_MAX_REDIRECTS: u32 = 3;

/// What the client does with a `3xx` that carries a `Location`.
///
/// Two different jobs, not two values of one number. A client that *consumes*
/// an API wants to arrive, so it follows a bounded chain and treats an
/// unbounded one as an error. A client that *reports on* a destination — the
/// webhook delivery sender, whose answer goes into a ledger a tenant reads —
/// wants the `3xx` itself, because "your endpoint answered 302" is the finding.
/// Spelling the second as a cap of zero would be a pun: it would throw away the
/// status and say "too many redirects" about a chain the caller never wanted
/// to walk.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Redirects {
    /// Do not follow. A `3xx` comes back as the destination's answer, exactly
    /// as `reqwest::redirect::Policy::none()` would give it, with the pinned
    /// dial and the policy check still in front of it.
    ///
    /// Nothing is dialled for the hop, so there is nothing here for the policy
    /// to vet: the `Location` is data the caller may read and ignore.
    Never,
    /// Follow up to this many hops, running the policy over every one of them.
    /// One hop past the cap is [`SendError::TooManyRedirects`]. `UpTo(0)` means
    /// a redirect is itself a failure — the strict reading a caller takes when
    /// it expects its destination to answer directly.
    UpTo(u32),
}

/// Why a guarded client could not be built.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum ClientError {
    /// `reqwest` refused the configuration — a TLS backend that will not
    /// initialise, most often.
    #[error("the outbound client could not be built: {0}")]
    Build(#[source] reqwest::Error),
}

/// Why a request did not come back with an answer.
///
/// Apart from [`ClientError`] because these are per-request and that one is
/// per-client: a client that built is a client that built.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum SendError {
    /// The request could not be built from what the caller assembled.
    #[error("the request could not be built: {0}")]
    Build(#[source] reqwest::Error),
    /// `reqwest` could not complete the exchange. A refusal by the guard
    /// arrives this way too, wrapped by `reqwest`'s connector — read the
    /// error's `source()` chain, not its message, which only ever says "error
    /// sending request".
    #[error("the request failed: {0}")]
    Send(#[source] reqwest::Error),
    /// A redirect hop was refused by the policy. Carries the destination,
    /// because a chain reaching for a blocked address is the one thing in this
    /// enum an operator must be able to see without a debugger.
    #[error("a redirect to {target} was refused: {source}")]
    Hop {
        /// Where the hop was going.
        target: String,
        /// Why the policy refused it.
        #[source]
        source: EgressError,
    },
    /// The chain was longer than the cap.
    #[error("the destination redirected more than {cap} times; it was still going to {target}")]
    TooManyRedirects {
        /// The cap that was reached.
        cap: u32,
        /// The hop that was not taken.
        target: String,
    },
    /// A `Location` that could not be read as a URL, relative or absolute.
    #[error("the redirect's Location ({location}) is not a URL: {reason}")]
    BadLocation {
        /// What the header said.
        location: String,
        /// Why it could not be read.
        reason: String,
    },
    /// A `301`, `302` or `303` arrived in answer to a request that carries a
    /// body. Following it would deliver the next destination a method and a
    /// body that are not the ones the caller wrote. A destination that wants
    /// the body moved can answer `307` or `308`, which preserve both.
    #[error(
        "the destination answered {status} to a {method}, which would silently \
         drop the body; a destination that wants it moved must answer 307 or 308"
    )]
    MethodWouldChange {
        /// The status that arrived.
        status: u16,
        /// The method that was sent.
        method: String,
    },
    /// A hop arrived for a request whose body is a stream, which cannot be
    /// sent twice.
    #[error("the destination redirected a request whose body cannot be replayed")]
    BodyNotReplayable,
    /// This destination's circuit breaker is open: nothing was dialled.
    ///
    /// Apart from [`SendError::Send`] on purpose. A caller deciding whether to
    /// retry needs "we did not try" to read differently from "we tried and the
    /// connection failed", and a retry into an open breaker is the thing the
    /// breaker exists to prevent.
    #[error("the circuit breaker for {origin} is open; nothing was dialled")]
    BreakerOpen {
        /// The origin whose breaker is open — scheme, host and port.
        origin: String,
    },
}

/// The resolver `reqwest` asks, which asks the policy.
///
/// It applies **both** halves of the check to a name, in the order the rest of
/// this module applies them: [`EgressPolicy::check_host`] to the name as written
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
    redirects: Redirects,
    /// Shared by every clone, so one dead destination trips its circuit for all
    /// of them — the same property the webhook engine's map has, and the reason
    /// a breaker per client clone would be no breaker at all.
    breakers: Option<Arc<Breakers>>,
}

impl GuardedClient {
    /// Start building a client over this policy and this lookup.
    #[must_use]
    pub fn builder(policy: EgressPolicy, resolver: Arc<dyn HostResolver>) -> GuardedClientBuilder {
        GuardedClientBuilder {
            resolver: GuardedResolver::new(policy, resolver),
            connect_timeout: DEFAULT_CONNECT_TIMEOUT,
            read_timeout: DEFAULT_READ_TIMEOUT,
            redirects: Redirects::UpTo(DEFAULT_MAX_REDIRECTS),
            breaker: None,
            roots: Vec::new(),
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
    pub fn request(&self, method: Method, url: &str) -> Result<GuardedRequest, EgressError> {
        self.policy.check_url(url)?;
        Ok(GuardedRequest {
            client: self.client.clone(),
            policy: self.policy.clone(),
            redirects: self.redirects,
            breakers: self.breakers.clone(),
            inner: self.client.request(method, url),
        })
    }

    /// [`GuardedClient::request`] with `GET`.
    ///
    /// # Errors
    ///
    /// As [`GuardedClient::request`].
    pub fn get(&self, url: &str) -> Result<GuardedRequest, EgressError> {
        self.request(Method::GET, url)
    }

    /// [`GuardedClient::request`] with `POST`.
    ///
    /// # Errors
    ///
    /// As [`GuardedClient::request`].
    pub fn post(&self, url: &str) -> Result<GuardedRequest, EgressError> {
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
/// The four things a caller may change are the two timeouts, the redirect cap
/// and whether there is a breaker at all. That `reqwest` follows no redirect by itself, that the hops are
/// validated here instead, that the resolver is this module's and that the policy
/// is consulted are **not** configurable: they are the guard.
#[derive(Clone, Debug)]
pub struct GuardedClientBuilder {
    resolver: GuardedResolver,
    connect_timeout: Duration,
    read_timeout: Duration,
    redirects: Redirects,
    breaker: Option<BreakerConfig>,
    roots: Vec<reqwest::Certificate>,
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

    /// How many hops a chain may take, each one validated. `0` makes a redirect
    /// itself a failure.
    ///
    /// The default is [`DEFAULT_MAX_REDIRECTS`]. To get the `3xx` back as the
    /// destination's answer instead of an error, call [`Self::never_follow`].
    #[must_use]
    pub fn max_redirects(mut self, hops: u32) -> Self {
        self.redirects = Redirects::UpTo(hops);
        self
    }

    /// Follow nothing: a `3xx` is returned as the destination's answer.
    ///
    /// This is what a caller wants when the destination's status is the point —
    /// the webhook delivery sender records it in a ledger a tenant reads, and
    /// "302" there is a misconfigured endpoint the tenant can go and fix. It is
    /// the behaviour `reqwest::redirect::Policy::none()` gave that sender before
    /// this client existed, kept intact, with the pinned dial added under it.
    ///
    /// See [`Redirects`] for why this is not spelled `max_redirects(0)`.
    #[must_use]
    pub fn never_follow(mut self) -> Self {
        self.redirects = Redirects::Never;
        self
    }

    /// Trust one more certificate authority, on top of the platform roots.
    ///
    /// For a deployment whose receivers sit behind a private PKI, and for a test
    /// that serves its receiver under a self-signed certificate: handing the
    /// certificate in keeps verification ON, which is the difference between
    /// this and `reqwest`'s `danger_accept_invalid_certs`. That switch is not
    /// offered here and will not be: a guard whose TLS verification a caller can
    /// turn off is a guard an attacker on the path walks through, and every test
    /// in this repository that reached for it had a certificate in hand it could
    /// have passed instead.
    #[must_use]
    pub fn add_root_certificate(mut self, certificate: reqwest::Certificate) -> Self {
        self.roots.push(certificate);
        self
    }

    /// Give every destination its own circuit breaker.
    ///
    /// Off unless called: a client built without this holds no breaker, no map
    /// and no lock. One breaker per **origin** — scheme, host and port — so a
    /// dead `:8443` does not take a live `:443` with it, and every hop of a
    /// redirect chain asks the breaker of its own destination.
    ///
    /// Only a request that produced **no response** counts as a failure: a
    /// connection that will not open, a handshake that fails, a lookup that does
    /// not answer, a timeout. A `500` is a host that is up, and so a success
    /// here — the webhook engine's own per-endpoint breaker is the one that
    /// judges a `5xx`, and it stays where it is. The owner's decision
    /// (2026-12-19); the whole argument is in this module's `breaker` module.
    #[must_use]
    pub fn with_breaker(mut self, config: BreakerConfig) -> Self {
        self.breaker = Some(config);
        self
    }

    /// Build it.
    ///
    /// # Errors
    ///
    /// [`ClientError::Build`] if `reqwest` refuses the configuration.
    pub fn build(self) -> Result<GuardedClient, ClientError> {
        let policy = self.resolver.policy().clone();
        let mut builder = reqwest::Client::builder();
        for root in self.roots {
            builder = builder.add_root_certificate(root);
        }
        let client = builder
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
        Ok(GuardedClient {
            client,
            policy,
            redirects: self.redirects,
            breakers: self.breaker.map(|config| Arc::new(Breakers::new(config))),
        })
    }
}

/// A request the policy has approved, which can only be sent through the loop.
///
/// [`GuardedClient::request`] used to hand out `reqwest`'s own `RequestBuilder`,
/// and whoever called `.send()` on that got `reqwest`'s single, unvalidated
/// exchange — the unguarded path ADR 0045 says the framework does not have.
/// This type has no `reqwest` terminal on it: the only way to send what it holds
/// is [`GuardedRequest::send`], which runs the chain through the policy. The
/// owner's decision (2026-12-19).
///
/// The builder surface is deliberately small — headers, a body, a per-request
/// timeout. Anything else is added when a caller needs it, rather than
/// re-exporting a surface whose terminal operations would have to be audited one
/// by one. `header` takes a [`HeaderName`] and a [`HeaderValue`] rather than
/// `reqwest`'s generic `TryFrom` pair, so that this module does not take a direct
/// dependency on `http` to spell the bounds.
#[must_use = "a request does nothing until it is sent"]
pub struct GuardedRequest {
    client: reqwest::Client,
    policy: EgressPolicy,
    redirects: Redirects,
    breakers: Option<Arc<Breakers>>,
    inner: RequestBuilder,
}

impl std::fmt::Debug for GuardedRequest {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("GuardedRequest")
            .field("policy", &self.policy)
            .field("redirects", &self.redirects)
            .finish_non_exhaustive()
    }
}

impl GuardedRequest {
    /// Add one header.
    pub fn header(mut self, name: HeaderName, value: HeaderValue) -> Self {
        self.inner = self.inner.header(name, value);
        self
    }

    /// Add a whole map of headers.
    pub fn headers(mut self, headers: HeaderMap) -> Self {
        self.inner = self.inner.headers(headers);
        self
    }

    /// Set the body.
    ///
    /// A body that is a stream cannot be replayed, so a redirect arriving for
    /// one is [`SendError::BodyNotReplayable`] rather than a silently truncated
    /// second request.
    pub fn body<B: Into<reqwest::Body>>(mut self, body: B) -> Self {
        self.inner = self.inner.body(body);
        self
    }

    /// Bound this one request, over and above the client's read timeout.
    pub fn timeout(mut self, timeout: Duration) -> Self {
        self.inner = self.inner.timeout(timeout);
        self
    }

    /// Send it, following and validating every hop.
    ///
    /// # Errors
    ///
    /// Any [`SendError`]. A hop the policy refuses is
    /// [`SendError::Hop`] and carries the destination; a chain longer than the
    /// cap is [`SendError::TooManyRedirects`].
    pub async fn send(self) -> Result<Response, SendError> {
        let request = self.inner.build().map_err(SendError::Build)?;
        let client = self.client;
        crate::egress::redirect::follow(
            &self.policy,
            self.redirects,
            self.breakers.as_deref(),
            request,
            move |request| {
                let client = client.clone();
                async move { client.execute(request).await }
            },
        )
        .await
    }
}
