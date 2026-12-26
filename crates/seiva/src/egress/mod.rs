//! The shared egress guard (ADR 0045): which addresses the framework may dial.
//!
//! Every outbound call made on behalf of a tenant is attacker-influenced: a
//! webhook endpoint a tenant typed in, a recipient domain whose MX a mailer is
//! about to look up, a Web Push endpoint, an OIDC discovery document. Left
//! unchecked, each is a Server-Side Request Forgery vector — the classic payoff
//! being `http://169.254.169.254/`, the cloud metadata service, which hands over
//! credentials to anything inside the network that asks.
//!
//! Before this module the framework had one good check, inside the webhook
//! delivery engine, reachable by nothing else. This is that check, shared.
//!
//! # What it enforces
//!
//! - **The scheme.** `https` only, unless a policy says otherwise.
//! - **The address ranges.** Loopback, link-local (which is where
//!   `169.254.169.254` lives), RFC 1918 private space, carrier-grade NAT,
//!   unique-local IPv6, multicast, the reserved and special-purpose ranges, the
//!   unspecified and broadcast addresses, and the `localhost` name. An IPv6 address
//!   that carries an IPv4 one (NAT64, 6to4) is judged by the IPv4 one. These are
//!   **fixed**: see below.
//! - **A denylist**, and an **allowlist** that narrows what is left. An entry is
//!   a host (`example.com`, `.example.com`) or an address range
//!   (`203.0.113.0/24`, and `203.0.113.5` for one address).
//!
//! # Which entry speaks at which door
//!
//! A rule judges the identity it is about. A **host** rule judges the host as
//! written; a **range** judges an address. So:
//!
//! - [`EgressPolicy::check_url`] and [`EgressPolicy::check_host`] see a host.
//!   Host rules apply. A range applies only when the host *is* an address
//!   literal, because only then is there an address to judge.
//! - [`EgressPolicy::check_ip`] sees an address and no host. Ranges apply; host
//!   rules cannot, and do not refuse it for failing to match a rule that was
//!   never about addresses.
//!
//! That per-kind reading is what makes the allowlist satisfied **once**. A
//! policy narrowed to `.example.com` keeps working through the resolved check:
//! the name satisfies the allowlist at the host, and the addresses behind it
//! pass an address door that an all-host allowlist has nothing to say at. Where
//! a policy carries **both** kinds, both are asked — `.example.com` and
//! `203.0.113.0/24` together mean a host under `example.com` *and* an address in
//! that range — because an allowlist of ranges that any allowlisted name could
//! walk around is a guard with a hole, and this module has no escape hatches.
//!
//! A range on the **denylist** is the entry a host rule cannot write:
//! `deny_host("10.0.0.5")` refuses `https://10.0.0.5/` and says nothing about a
//! name that resolves to `10.0.0.5`, because a resolved address was never
//! written anywhere. `deny_cidr` is matched against the address, so it is
//! refused wherever the address turns up.
//!
//! # What it does not do, and what that means for a caller
//!
//! **It does not resolve DNS.** [`EgressPolicy::check_url`] sees the host as it
//! is written, so `https://internal.example.com/` pointing at `10.0.0.5` passes
//! it. That is why [`EgressPolicy::check_ip`] exists and is public: a caller that
//! resolves — or a transport that dials — runs the resolved address through the
//! same ranges, which is the only way to close **DNS rebinding**, where a name
//! resolves to a public address for the check and a private one for the connect.
//! Doing that resolution, pinning the validated address and connecting to it are
//! ADR 0045's next slices; this module deliberately has no DNS and no HTTP client,
//! because a guard that drags `reqwest` in is a guard a module like `seiva::mail`
//! cannot use.
//!
//! **It does not follow redirects, and neither must its caller.** A public
//! endpoint answering `302 Location: http://169.254.169.254/` walks around a
//! check of the registered URL without the check ever being wrong. A client built
//! on this guard is built with redirects **off** until the ADR's manual,
//! re-validating redirect loop exists.
//!
//! # Why the allowlist does not unblock a private address
//!
//! An allowlist narrows what is permitted; it is not an escape hatch. A host on
//! the allowlist that resolves into — or *is* — a blocked range is still refused,
//! and that is on purpose: the whole value of a guard is that there is no
//! supported way to turn it off, and "allow this one internal address" is how a
//! guard becomes a suggestion. A deployment that genuinely must reach an internal
//! service does it with its own client, outside the framework's outbound path,
//! and owns that decision where a reader can see it.
//!
//! ```
//! use seiva::egress::{EgressError, EgressPolicy};
//!
//! let policy = EgressPolicy::https_only();
//! assert!(policy.check_url("https://hooks.example.com/ingest").is_ok());
//! assert_eq!(
//!     policy.check_url("https://169.254.169.254/latest/meta-data/"),
//!     Err(EgressError::Blocked),
//! );
//!
//! // An allowlist narrows: only these hosts, and still not a blocked one.
//! let narrow = EgressPolicy::https_only().allow_host(".example.com");
//! assert!(narrow.check_url("https://hooks.example.com/ingest").is_ok());
//! assert_eq!(
//!     narrow.check_url("https://hooks.elsewhere.test/"),
//!     Err(EgressError::NotAllowed),
//! );
//! ```

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};

use url::{Host, Url};

/// Address ranges for the allowlist and the denylist: the `Cidr` type and its
/// parser.
///
/// Not behind a feature: a range is `std::net` arithmetic and a string split,
/// and the whole point of the lists carrying ranges is that every caller of
/// this module can write one.
pub mod cidr;

pub use cidr::{Cidr, CidrError};

/// Resolve-and-pin: the host-resolution port, the check that reads a name's
/// addresses, and the `tokio` resolver behind it.
///
/// Behind the `egress-resolve` feature, so the default build of this module stays `url`
/// plus `thiserror` and a caller that only asks `check_url` links no runtime.
#[cfg(feature = "egress-resolve")]
pub mod resolve;

#[cfg(feature = "egress-resolve")]
pub use resolve::{
    check_host_resolved, check_url_resolved, HostResolver, ResolveError, SystemResolver,
};

// The short resolution cache the Decision asks for. Documented in the module.
#[cfg(feature = "egress-resolve")]
pub mod cache;

#[cfg(feature = "egress-resolve")]
pub use cache::CachingResolver;

/// The guarded outbound client: a `reqwest` resolver that asks this policy, a
/// client built with bounded timeouts, and a redirect loop that re-validates
/// every hop instead of letting `reqwest` follow one unchecked.
///
/// Behind the `egress-client` feature. A crate that only wanted to know whether a URL
/// is allowed must not link an HTTP stack to find out.
#[cfg(feature = "egress-client")]
pub mod client;
// The per-destination circuit breaker and the one notion of a destination they
// and the redirect loop share. Private, and plain comments for the reason the
// next block gives.
#[cfg(feature = "egress-client")]
mod breaker;
#[cfg(feature = "egress-client")]
mod origin;
// The redirect loop. Private: its rules are the client's behaviour, not a
// surface, and they are proved by that module's own unit tests. A plain comment
// and not a doc comment: a `///` here and the `//!` inside the file merge, and
// rustdoc then resolves the file's intra-doc links in the CRATE root instead of
// the module, so every link to one of the module's own items dangles. Measured
// under `--all-features --document-private-items`, which the `docs` CI job does
// not run, so it would never have reddened a check.
#[cfg(feature = "egress-client")]
mod redirect;

#[cfg(feature = "egress-client")]
pub use client::{
    ClientError, GuardedClient, GuardedClientBuilder, GuardedRequest, GuardedResolver, Redirects,
    SendError,
};

/// Why a destination was refused.
///
/// `#[non_exhaustive]`: ADR 0045 names rules this module does not enforce yet (a
/// redirect cap, a per-host breaker), and each will want to say so.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum EgressError {
    /// Nothing could be parsed, so nothing could be checked — and so nothing is
    /// sent. A guard that lets an unreadable URL through on the grounds that it
    /// found no fault with it is not a guard.
    #[error("the destination is not a URL")]
    Unparseable,
    /// The scheme is not one the policy permits. Carries what was written, so an
    /// operator sees `http` rather than guessing.
    #[error("the scheme {0} is not permitted; this policy allows only {1}")]
    Scheme(String, String),
    /// The URL carried no host to check.
    #[error("the destination has no host")]
    NoHost,
    /// The host is `localhost`, or an address in a loopback, link-local
    /// (including the metadata address), private, carrier-grade-NAT,
    /// unique-local, unspecified or broadcast range.
    #[error("the destination is a blocked (private, loopback or metadata) address")]
    Blocked,
    /// This policy carries an allowlist and the host is not on it.
    #[error("the destination is not on this policy's allowlist")]
    NotAllowed,
    /// The host is on this policy's denylist.
    #[error("the destination is on this policy's denylist")]
    Denied,
    /// The host is a name, and the lookup that would have turned it into
    /// addresses did not answer. Carries the resolver's own words, because an
    /// operator reading a log needs to tell a timeout from a `SERVFAIL`.
    ///
    /// Apart from [`EgressError::Blocked`] on purpose: nothing was refused
    /// here, nothing was approved either, and a caller deciding whether to
    /// retry needs those to be different answers. Only
    /// `resolve::check_url_resolved` returns it; `check_url` resolves nothing
    /// and never can.
    ///
    /// Plain text and not an intra-doc link on purpose: the `resolve` module is
    /// behind a feature, and the `docs` CI job runs
    /// `cargo doc --no-deps --workspace --document-private-items` with no
    /// `--all-features`, so the link dangles and `-D warnings` fails the job.
    /// Measured, not assumed — it failed exactly that way on this slice's first
    /// pull request, and `cargo doc --all-features` locally does not reproduce
    /// it. `seiva::mail` has the same note for the same reason.
    #[error("the destination's host could not be resolved: {0}")]
    Unresolvable(String),
}

/// One entry of an allowlist or a denylist.
///
/// `example.com` matches that host and nothing else. `.example.com` matches any
/// host under it, and **not** `example.com` itself — a leading dot is how the
/// framework's own configuration spells "and everything below", and spelling it
/// as a bare suffix would make `notexample.com` match `example.com`.
#[derive(Debug, Clone, PartialEq, Eq)]
struct HostRule {
    /// Lower-cased, trailing dot removed.
    value: String,
    /// Whether it matches subdomains instead of the host itself.
    suffix: bool,
}

impl HostRule {
    fn new(rule: &str) -> Self {
        let suffix = rule.starts_with('.');
        Self {
            value: normalise_host(rule.trim_start_matches('.')),
            suffix,
        }
    }

    fn matches(&self, host: &str) -> bool {
        if self.suffix {
            host.len() > self.value.len() + 1
                && host.ends_with(&self.value)
                && host.as_bytes()[host.len() - self.value.len() - 1] == b'.'
        } else {
            host == self.value
        }
    }
}

/// One entry of a list: a host rule, or an address range.
///
/// Two kinds in one list rather than two lists, because a denylist is "any of
/// these refuses" whatever shape the entries are, and splitting it would make
/// `deny_host` and `deny_cidr` look like different mechanisms instead of two
/// spellings of one entry.
///
/// Which kind applies where is the part worth reading: **a rule judges the
/// identity it is about.** A host rule judges the host as written; a range
/// judges an address. A bare [`EgressPolicy::check_ip`] has no host, so only
/// ranges speak there; a name that was never resolved has no address, so only
/// host rules speak at [`EgressPolicy::check_url`].
#[derive(Debug, Clone, PartialEq, Eq)]
enum Rule {
    Host(HostRule),
    Cidr(Cidr),
}

/// A hostname as a resolver would compare it: lower-case, no trailing dot.
///
/// `LOCALHOST.` and `localhost` are the same name, and a guard that treats them
/// as different is a guard with a one-character bypass.
fn normalise_host(host: &str) -> String {
    host.trim_end_matches('.').to_ascii_lowercase()
}

/// Which destinations an outbound path may dial.
///
/// Built by the composition root and injected; the **mechanism** — the blocked
/// ranges, and the parsing — is fixed and not configurable, for the reason given
/// in the crate documentation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EgressPolicy {
    schemes: Vec<String>,
    allowed: Vec<Rule>,
    denied: Vec<Rule>,
    /// Ranges that override the built-in block. Empty in every policy that did
    /// not ask for one, which is the only safe default.
    permitted_blocked: Vec<Cidr>,
}

impl Default for EgressPolicy {
    /// [`EgressPolicy::https_only`] — the only default worth having.
    fn default() -> Self {
        Self::https_only()
    }
}

impl EgressPolicy {
    /// TLS only, no allowlist, no denylist: the blocked ranges and nothing more.
    ///
    /// This is the policy every outbound path gets unless a product narrows it,
    /// and it is named rather than spelled `default()` so the call site says what
    /// it permits.
    #[must_use]
    pub fn https_only() -> Self {
        Self {
            schemes: vec!["https".to_owned()],
            allowed: Vec::new(),
            denied: Vec::new(),
            permitted_blocked: Vec::new(),
        }
    }

    /// Permit another scheme.
    ///
    /// There is a legitimate caller for this and it is not a web request: a mail
    /// relay is not reached over HTTP at all, and a product that fetches from an
    /// internal registry may speak something else. What it is *not* for is
    /// permitting `http` to a tenant's endpoint, which is a decision about
    /// confidentiality and not about egress.
    #[must_use]
    pub fn allow_scheme(mut self, scheme: &str) -> Self {
        let scheme = scheme.to_ascii_lowercase();
        if !self.schemes.contains(&scheme) {
            self.schemes.push(scheme);
        }
        self
    }

    /// Narrow this policy to the hosts on its allowlist.
    ///
    /// `example.com` is that host; `.example.com` is everything below it. An
    /// allowlisted host in a blocked range is still refused — see the crate
    /// documentation for why there is no escape hatch here.
    #[must_use]
    pub fn allow_host(mut self, rule: &str) -> Self {
        self.allowed.push(Rule::Host(HostRule::new(rule)));
        self
    }

    /// Narrow this policy to the address ranges on its allowlist.
    ///
    /// A range judges an **address**, so this narrows the door a resolved
    /// address comes through — [`check_ip`](Self::check_ip), and so every
    /// address `resolve::check_url_resolved` got back — and the host door only
    /// when the host *is* an address literal.
    ///
    /// It does not narrow a **name**: an allowlist of ranges and nothing else
    /// lets `https://example.com/` past [`check_url`](Self::check_url), which
    /// resolves nothing and so has no address to judge. That is the same limit
    /// `check_url` already documents, and the resolved check is where a range
    /// allowlist bites.
    ///
    /// An allowlisted range does **not** unblock a blocked one: an address in
    /// `10.0.0.0/8` is refused whether or not `10.0.0.0/8` is on this list, for
    /// the reason in the crate documentation.
    #[must_use]
    pub fn allow_cidr(mut self, range: Cidr) -> Self {
        self.allowed.push(Rule::Cidr(range));
        self
    }

    /// Refuse a host, whatever else this policy says.
    ///
    /// Checked before the allowlist, so an entry here wins: "everything under
    /// `.example.com` except `internal.example.com`" is two calls and says what
    /// it means.
    #[must_use]
    pub fn deny_host(mut self, rule: &str) -> Self {
        self.denied.push(Rule::Host(HostRule::new(rule)));
        self
    }

    /// Refuse an address range, whatever else this policy says.
    ///
    /// This is the entry [`deny_host`](Self::deny_host) cannot write. A host
    /// rule matches the host **as written**, so `deny_host("10.0.0.5")` refuses
    /// `https://10.0.0.5/` and says nothing at all about a *name* that resolves
    /// to `10.0.0.5` — because a resolved address was never written anywhere. A
    /// range is matched against the address, so it is refused wherever the
    /// address turns up: the host door, [`check_ip`](Self::check_ip), and every
    /// address behind a name.
    ///
    /// `10.0.0.5` parses as `10.0.0.5/32`, so one address is a range too.
    #[must_use]
    pub fn deny_cidr(mut self, range: Cidr) -> Self {
        self.denied.push(Rule::Cidr(range));
        self
    }

    /// Permit a range the built-in block would otherwise refuse.
    ///
    /// **This is the only supported way to weaken this guard, and it is named to
    /// be noticed in a code review.** Everything else on this policy narrows:
    /// [`allow_host`](EgressPolicy::allow_host) and
    /// [`allow_cidr`](EgressPolicy::allow_cidr) restrict what is reachable,
    /// and allow-listing a blocked address does **not** reach it — three tests
    /// in `tests/policy.rs` say so and still do. This method is the exception,
    /// and the exception exists for one reason: a deployment whose webhook
    /// endpoints, mail relay or object store live on its **own** private network
    /// is not attacking itself, and an absolute block makes the framework
    /// unusable on-premises rather than safe there. The owner's decision
    /// (2026-12-19).
    ///
    /// What it does **not** do:
    ///
    /// - It does not beat a denylist. [`deny_cidr`](EgressPolicy::deny_cidr) and
    ///   [`deny_host`](EgressPolicy::deny_host) are read first and still win, so
    ///   a deployment can permit `10.0.0.0/8` and still refuse `10.0.0.5`.
    /// - It does not widen an allowlist. A policy that narrows still narrows: a
    ///   permitted range that is not also allowed is refused as
    ///   [`EgressError::NotAllowed`].
    /// - It does not permit the **name** `localhost`, or anything under
    ///   `.localhost`. Those are refused by name, before any address exists, and
    ///   stay refused however much of `127.0.0.0/8` is permitted. A caller that
    ///   means a local service names it and resolves it, which is what a test
    ///   server does.
    ///
    /// Write the narrowest range that does the job. `127.0.0.1/32` is a
    /// decision; `0.0.0.0/0` is turning the guard off, and this method will let
    /// you, which is why it reads the way it does.
    #[must_use]
    pub fn permit_blocked_cidr(mut self, range: Cidr) -> Self {
        self.permitted_blocked.push(range);
        self
    }

    /// Check a destination URL before anything is dialled.
    ///
    /// Remember what this cannot see: the host is checked **as written**, so a
    /// name that resolves into a blocked range passes. Run the resolved address
    /// through [`check_ip`](EgressPolicy::check_ip) too.
    ///
    /// # Errors
    ///
    /// [`EgressError::Unparseable`], [`EgressError::Scheme`],
    /// [`EgressError::NoHost`], [`EgressError::Denied`],
    /// [`EgressError::NotAllowed`] or [`EgressError::Blocked`], in that order of
    /// checking.
    pub fn check_url(&self, url: &str) -> Result<(), EgressError> {
        let parsed = Url::parse(url).map_err(|_| EgressError::Unparseable)?;
        let scheme = parsed.scheme();
        if !self.schemes.iter().any(|allowed| allowed == scheme) {
            return Err(EgressError::Scheme(
                scheme.to_owned(),
                self.schemes.join(", "),
            ));
        }
        let host = parsed.host().ok_or(EgressError::NoHost)?;
        self.check_parsed_host(&host)
    }

    /// Check a bare host — no scheme, no port — before anything is dialled.
    ///
    /// For a destination that is not a URL and never was: an SMTP relay, an LDAP
    /// server, a cache. `check_url` is the wrong shape for those, and the wrong
    /// shape is how a caller ends up writing its own host check and getting the
    /// `0x7f.0.0.1` spellings wrong. This is the same check `check_url` runs
    /// after the scheme, literally — one function, called from both — so a host
    /// cannot be refused through one door and allowed through the other.
    ///
    /// It parses with the WHATWG host parser, so `localhost`, `127.0.0.1`,
    /// `2130706433`, `0x7f.0.0.1`, `[::1]` and `[::ffff:127.0.0.1]` are all the
    /// same answer, and an international name is compared in its ASCII form.
    ///
    /// Remember what this cannot see, exactly as `check_url` cannot: the host is
    /// checked **as written**, so a name that resolves into a blocked range
    /// passes.
    ///
    /// # Errors
    ///
    /// [`EgressError::Unparseable`] if `host` is not a host — which includes a
    /// host with a port stuck to it, because `relay.example.com:587` is two
    /// things and this function takes one. Otherwise
    /// [`EgressError::NoHost`], [`EgressError::Denied`],
    /// [`EgressError::NotAllowed`] or [`EgressError::Blocked`].
    pub fn check_host(&self, host: &str) -> Result<(), EgressError> {
        if host.trim().is_empty() {
            return Err(EgressError::NoHost);
        }
        let parsed = Host::parse(host).map_err(|_| EgressError::Unparseable)?;
        self.check_parsed_host(&parsed)
    }

    /// The host half of the check, shared by [`check_url`](Self::check_url) and
    /// [`check_host`](Self::check_host).
    /// Generic over the host's own string type because `Url::host` hands back a
    /// `Host<&str>` and `Host::parse` a `Host<String>`. Making the two callers
    /// convert would mean an allocation on the URL path for nothing, and copying
    /// the body would mean two implementations of one rule.
    fn check_parsed_host<S: AsRef<str>>(&self, host: &Host<S>) -> Result<(), EgressError> {
        // The host rules are matched on the host as written — an IP literal
        // included, which is how a product denies one spelling of an address
        // without denying its whole range. The ranges on the lists are not
        // matched here: they judge an address, and the two IP arms below reach
        // `check_ip`, which is where they are applied. A name has no address to
        // judge at all, which is the limit this function already documents.
        let written = normalise_host(&host.to_string());
        if written.is_empty() {
            return Err(EgressError::NoHost);
        }
        if host_rules(&self.denied).any(|rule| rule.matches(&written)) {
            return Err(EgressError::Denied);
        }
        if narrows_hosts(&self.allowed) && !host_rules(&self.allowed).any(|r| r.matches(&written)) {
            return Err(EgressError::NotAllowed);
        }

        match host {
            Host::Domain(name) => {
                let name = normalise_host(name.as_ref());
                if name.is_empty() {
                    return Err(EgressError::NoHost);
                }
                if name == "localhost" || name.ends_with(".localhost") {
                    return Err(EgressError::Blocked);
                }
                // Any other name resolves to something this module cannot see.
                Ok(())
            }
            Host::Ipv4(v4) => self.check_ip(IpAddr::V4(*v4)),
            Host::Ipv6(v6) => self.check_ip(IpAddr::V6(*v6)),
        }
    }

    /// Check one resolved address.
    ///
    /// Public because the ranges must be the same ones wherever they are applied:
    /// a caller that resolves a name itself — a mailer looking up an MX, a
    /// transport pinning an address before it connects — asks this, rather than
    /// writing the range list a second time and getting one of them wrong.
    ///
    /// It applies the **ranges on this policy's lists** as well as the fixed
    /// blocked ones. Before ADR 0045's F1b it applied only the fixed ones, which
    /// meant a denied destination was bypassed by any name that resolved to it:
    /// `seiva::mail::dns` calls nothing but this function, so a deployment's
    /// denylist reached the mail path not at all.
    ///
    /// The **host** rules are not applied here, and cannot be: there is no host.
    /// So an allowlist of host rules does not refuse every address — it narrows
    /// the door it can speak about and stays quiet at this one. That is what
    /// keeps a name-shaped allowlist working through
    /// `resolve::check_url_resolved`, which satisfies the allowlist once, at the
    /// host, and then brings each address through here.
    ///
    /// # Errors
    ///
    /// [`EgressError::Denied`] if a range on the denylist contains it,
    /// [`EgressError::NotAllowed`] if this policy's allowlist carries ranges and
    /// none contains it, or [`EgressError::Blocked`] if it is in a range this
    /// guard refuses outright — which an allowlisted range does not undo.
    pub fn check_ip(&self, ip: IpAddr) -> Result<(), EgressError> {
        // An address that carries an IPv4 one reaches both names of the destination,
        // so a range that holds either of them speaks about it.
        let inside = embedded_v4(ip);
        let holds =
            |range: &Cidr| range.contains(ip) || inside.is_some_and(|v4| range.contains(v4.into()));
        if cidr_rules(&self.denied).any(holds) {
            return Err(EgressError::Denied);
        }
        if narrows_addresses(&self.allowed) && !cidr_rules(&self.allowed).any(holds) {
            return Err(EgressError::NotAllowed);
        }
        // The permit is read LAST, and only against the built-in block: the
        // denylist above has already won and the allowlist has already narrowed,
        // so permitting a range cannot smuggle an address past either of them.
        if is_blocked_ip(ip) && !self.permitted_blocked.iter().any(holds) {
            return Err(EgressError::Blocked);
        }
        Ok(())
    }
}

/// The host rules of a list, in order.
fn host_rules(list: &[Rule]) -> impl Iterator<Item = &HostRule> {
    list.iter().filter_map(|rule| match rule {
        Rule::Host(host) => Some(host),
        Rule::Cidr(_) => None,
    })
}

/// The address ranges of a list, in order.
fn cidr_rules(list: &[Rule]) -> impl Iterator<Item = &Cidr> {
    list.iter().filter_map(|rule| match rule {
        Rule::Cidr(range) => Some(range),
        Rule::Host(_) => None,
    })
}

/// Whether an allowlist has anything to say about a host as written.
///
/// Per kind, and not `!list.is_empty()`, because an allowlist that carries only
/// ranges has no opinion about a name and must not refuse one for failing to
/// match a rule that was never about names. The same question for addresses is
/// [`narrows_addresses`], and together they are how the allowlist is satisfied
/// **once** — at whichever door can judge the destination — instead of twice.
fn narrows_hosts(allowed: &[Rule]) -> bool {
    allowed.iter().any(|rule| matches!(rule, Rule::Host(_)))
}

/// Whether an allowlist has anything to say about an address. See
/// [`narrows_hosts`].
fn narrows_addresses(allowed: &[Rule]) -> bool {
    allowed.iter().any(|rule| matches!(rule, Rule::Cidr(_)))
}

/// Whether an address is a non-routable or SSRF-sensitive target.
fn is_blocked_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => is_blocked_v4(v4),
        IpAddr::V6(v6) => {
            // An IPv4-mapped v6 address (`::ffff:a.b.c.d`) is really a v4 target;
            // range-check the embedded v4 so it cannot bypass the v4 rules.
            if let Some(mapped) = v6.to_ipv4_mapped() {
                return is_blocked_v4(mapped);
            }
            match embedded_v4(ip) {
                Some(v4) => is_blocked_v4(v4),
                None => is_blocked_v6(v6),
            }
        }
    }
}

/// The IPv4 address that a translated IPv6 one leads to: the last 32 bits behind the
/// NAT64 prefix `64:ff9b::/96` (RFC 6052), or bits 16 to 47 of a 6to4 address
/// `2002::/16` (RFC 3056). A NAT64 gateway takes `64:ff9b::a9fe:a9fe` to
/// `169.254.169.254`. It is not simply blocked, because an IPv6-only network reaches
/// every public IPv4 host this way.
fn embedded_v4(ip: IpAddr) -> Option<Ipv4Addr> {
    let IpAddr::V6(v6) = ip else {
        return None;
    };
    let v4 = |high: u16, low: u16| Ipv4Addr::from((u32::from(high) << 16) | u32::from(low));
    match v6.segments() {
        [0x64, 0xff9b, 0, 0, 0, 0, high, low] | [0x2002, high, low, ..] => Some(v4(high, low)),
        _ => None,
    }
}

fn is_blocked_v4(v4: Ipv4Addr) -> bool {
    v4.is_loopback()            // 127.0.0.0/8
        || v4.is_private()      // 10/8, 172.16/12, 192.168/16
        || v4.is_link_local()   // 169.254.0.0/16 — includes the metadata 169.254.169.254
        || v4.is_documentation()
        || is_shared_v4(v4) // 100.64.0.0/10 CGNAT — not a legitimate destination
        || is_special_v4(v4)
}

/// The special-purpose ranges (RFC 6890) that std has no stable name for, with
/// multicast and the reserved space.
fn is_special_v4(v4: Ipv4Addr) -> bool {
    match v4.octets() {
        [0, ..] => true,            // 0.0.0.0/8, "this network"
        [192, 0, 0, _] => true,     // 192.0.0.0/24, protocol assignments
        [198, 18 | 19, ..] => true, // 198.18.0.0/15, benchmarking
        [224..=255, ..] => true,    // multicast, reserved and broadcast
        _ => false,
    }
}

/// 100.64.0.0/10, the RFC 6598 carrier-grade-NAT shared range (`is_shared` is
/// still unstable in std, so it is spelled out here).
fn is_shared_v4(v4: Ipv4Addr) -> bool {
    let o = v4.octets();
    o[0] == 100 && (o[1] & 0xc0) == 0x40
}

fn is_blocked_v6(v6: Ipv6Addr) -> bool {
    if v6.is_loopback() || v6.is_unspecified() {
        return true;
    }
    let segments = v6.segments();
    let special = match segments {
        [0, 0, 0, 0, 0, 0, ..] => true, // ::/96, IPv4-compatible (deprecated)
        [0x64, 0xff9b, 1, ..] => true,  // 64:ff9b:1::/48, local-use NAT64
        [0x100, 0, 0, 0, ..] => true,   // 100::/64, discard-only
        [0x2001, 0, ..] => true,        // 2001::/32, Teredo
        [0x2001, 0xdb8, ..] => true,    // 2001:db8::/32, documentation
        [0xfec0..=0xfeff, ..] => true,  // fec0::/10, site-local (deprecated)
        [0xff00..=0xffff, ..] => true,  // ff00::/8, multicast
        _ => false,
    };
    let seg0 = segments[0];
    // fe80::/10 unicast link-local (std's `is_unicast_link_local` is unstable).
    let link_local = (seg0 & 0xffc0) == 0xfe80;
    // fc00::/7 unique-local (std's `is_unique_local` is unstable).
    let unique_local = (seg0 & 0xfe00) == 0xfc00;
    link_local || unique_local || special
}
