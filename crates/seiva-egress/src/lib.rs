//! The shared egress guard (ADR 0045): which addresses the framework may dial.
//!
//! Every outbound call made on behalf of a tenant is attacker-influenced: a
//! webhook endpoint a tenant typed in, a recipient domain whose MX a mailer is
//! about to look up, a Web Push endpoint, an OIDC discovery document. Left
//! unchecked, each is a Server-Side Request Forgery vector — the classic payoff
//! being `http://169.254.169.254/`, the cloud metadata service, which hands over
//! credentials to anything inside the network that asks.
//!
//! Before this crate the framework had one good check, inside the webhook
//! delivery engine, reachable by nothing else. This is that check, shared.
//!
//! # What it enforces
//!
//! - **The scheme.** `https` only, unless a policy says otherwise.
//! - **The address ranges.** Loopback, link-local (which is where
//!   `169.254.169.254` lives), RFC 1918 private space, carrier-grade NAT,
//!   unique-local IPv6, the unspecified and broadcast addresses, and the
//!   `localhost` name. These are **fixed**: see below.
//! - **A denylist**, and an **allowlist** that narrows what is left.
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
//! ADR 0045's next slices; this crate deliberately has no DNS and no HTTP client,
//! because a guard that drags `reqwest` in is a guard a crate like `seiva-mail`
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
//! use seiva_egress::{EgressError, EgressPolicy};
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

#![forbid(unsafe_code)]

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};

use url::{Host, Url};

/// Resolve-and-pin: the host-resolution port, the check that reads a name's
/// addresses, and the `tokio` resolver behind it.
///
/// Behind the `resolve` feature, so the default build of this crate stays `url`
/// plus `thiserror` and a caller that only asks `check_url` links no runtime.
#[cfg(feature = "resolve")]
pub mod resolve;

#[cfg(feature = "resolve")]
pub use resolve::{check_url_resolved, HostResolver, ResolveError, SystemResolver};

/// Why a destination was refused.
///
/// `#[non_exhaustive]`: ADR 0045 names rules this crate does not enforce yet (a
/// redirect cap, address *ranges* on the lists), and each will want to say so.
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
    /// it. `seiva-mail` has the same note for the same reason.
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
    allowed: Vec<HostRule>,
    denied: Vec<HostRule>,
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
        self.allowed.push(HostRule::new(rule));
        self
    }

    /// Refuse a host, whatever else this policy says.
    ///
    /// Checked before the allowlist, so an entry here wins: "everything under
    /// `.example.com` except `internal.example.com`" is two calls and says what
    /// it means.
    #[must_use]
    pub fn deny_host(mut self, rule: &str) -> Self {
        self.denied.push(HostRule::new(rule));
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
        // The lists are about names and addresses alike, so they are matched on
        // the host as written — an IP literal included, which is how a product
        // denies one address without denying its whole range.
        let written = normalise_host(&host.to_string());
        if written.is_empty() {
            return Err(EgressError::NoHost);
        }
        if self.denied.iter().any(|rule| rule.matches(&written)) {
            return Err(EgressError::Denied);
        }
        if !self.allowed.is_empty() && !self.allowed.iter().any(|rule| rule.matches(&written)) {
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
                // Any other name resolves to something this crate cannot see.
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
    /// # Errors
    ///
    /// [`EgressError::Blocked`] if the address is in a range this guard refuses.
    #[allow(clippy::unused_self)] // The ranges are fixed; the receiver is the API.
    pub fn check_ip(&self, ip: IpAddr) -> Result<(), EgressError> {
        if is_blocked_ip(ip) {
            return Err(EgressError::Blocked);
        }
        Ok(())
    }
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
            is_blocked_v6(v6)
        }
    }
}

fn is_blocked_v4(v4: Ipv4Addr) -> bool {
    v4.is_loopback()            // 127.0.0.0/8
        || v4.is_private()      // 10/8, 172.16/12, 192.168/16
        || v4.is_link_local()   // 169.254.0.0/16 — includes the metadata 169.254.169.254
        || v4.is_unspecified()  // 0.0.0.0
        || v4.is_broadcast()    // 255.255.255.255
        || v4.is_documentation()
        || is_shared_v4(v4) // 100.64.0.0/10 CGNAT — not a legitimate destination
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
    let seg0 = v6.segments()[0];
    // fe80::/10 unicast link-local (std's `is_unicast_link_local` is unstable).
    let link_local = (seg0 & 0xffc0) == 0xfe80;
    // fc00::/7 unique-local (std's `is_unique_local` is unstable).
    let unique_local = (seg0 & 0xfe00) == 0xfc00;
    link_local || unique_local
}
