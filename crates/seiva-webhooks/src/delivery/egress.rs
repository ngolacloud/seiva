//! The delivery engine's egress guard — now a thin call into `seiva::egress`.
//!
//! A webhook endpoint is attacker-influenced data: left unchecked it is a
//! Server-Side Request Forgery (SSRF) vector — a tenant pointing it at
//! `http://169.254.169.254/…` to read cloud-metadata credentials, or at an
//! internal `10.x` service.
//!
//! The rules used to live here, and that was the problem ADR 0045 names: one
//! good check inside one engine, reachable by nothing else, with three more
//! outbound vectors (a mail relay's MX, Web Push, OIDC discovery) waiting for
//! their own copy of it. The rules now live in `seiva::egress`, which has no HTTP
//! client and no DNS so that every one of those callers can use it. What remains
//! here is [`validate_egress`] and this engine's own error type, so a caller that
//! matches on [`EgressError`] keeps matching on it.
//!
//! The two limitations that were documented here are the shared crate's now, and
//! both still hold: it **does not resolve DNS**, so a hostname that resolves to a
//! private address passes (`EgressPolicy::check_ip` is what a resolver-side check
//! calls, and ADR 0045's resolve-and-pin dial is a later slice); and the sender
//! must not follow redirects, or a public URL answering
//! `302 http://169.254.169.254/` walks around the check without it ever being
//! wrong. The delivery client is built with `redirect(Policy::none())` and two
//! tests prove it.

use seiva::egress::{EgressError as SharedError, EgressPolicy};

/// Why a destination URL was refused.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum EgressError {
    /// The URL is not `https://` — a webhook is delivered over TLS (ADR 0033).
    #[error("webhook endpoint must be https")]
    NotHttps,
    /// The URL carried no host to check.
    #[error("webhook endpoint has no host")]
    NoHost,
    /// The host is a loopback / link-local / private / metadata address (or the
    /// `localhost` name) — a non-routable SSRF target.
    #[error("webhook endpoint resolves to a blocked (private/loopback/metadata) address")]
    Blocked,
}

/// The policy a webhook destination is checked against: TLS, the blocked ranges,
/// and nothing narrower.
///
/// A per-tenant allowlist is a product decision this engine does not make — a
/// deployment that wants one builds the policy itself and checks before it
/// enqueues.
fn policy() -> EgressPolicy {
    EgressPolicy::https_only()
}

/// Validate a destination URL before an outbound POST.
///
/// # Errors
///
/// - [`EgressError::NotHttps`] if the scheme is not `https`.
/// - [`EgressError::NoHost`] if there is no host component, or nothing that
///   parses as a URL at all — nothing can be checked, so nothing is sent.
/// - [`EgressError::Blocked`] if the host is `localhost`/`*.localhost`, or an IP
///   literal in a loopback, link-local (incl. `169.254.169.254`), private
///   (RFC 1918 / unique-local), carrier-grade-NAT, unspecified or broadcast
///   range.
pub fn validate_egress(url: &str) -> Result<(), EgressError> {
    policy().check_url(url).map_err(|error| match error {
        SharedError::Scheme(..) => EgressError::NotHttps,
        SharedError::Unparseable | SharedError::NoHost => EgressError::NoHost,
        // Everything else this engine reports as "blocked": its policy carries no
        // lists, so `Denied` and `NotAllowed` cannot occur, and a future variant
        // of the shared error is a refusal either way.
        _ => EgressError::Blocked,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_plain_public_https_url_passes() {
        assert_eq!(validate_egress("https://hooks.example.com/ingest"), Ok(()));
        // A public IP literal is fine.
        assert_eq!(validate_egress("https://93.184.216.34/x"), Ok(()));
    }

    #[test]
    fn non_https_is_refused() {
        assert_eq!(
            validate_egress("http://hooks.example.com/"),
            Err(EgressError::NotHttps)
        );
    }

    #[test]
    fn the_cloud_metadata_address_is_blocked() {
        assert_eq!(
            validate_egress("https://169.254.169.254/latest/meta-data/"),
            Err(EgressError::Blocked)
        );
    }

    #[test]
    fn loopback_private_and_localhost_are_blocked() {
        for url in [
            "https://127.0.0.1/x",
            "https://localhost/x",
            "https://api.localhost/x",
            "https://10.0.0.5/x",
            "https://192.168.1.10:8443/x",
            "https://172.16.9.9/x",
            "https://[::1]/x",
            "https://[fe80::1]/x",
            "https://[fc00::1]/x",
        ] {
            assert_eq!(validate_egress(url), Err(EgressError::Blocked), "{url}");
        }
    }

    #[test]
    fn an_ipv4_mapped_v6_loopback_cannot_bypass_the_v4_rules() {
        assert_eq!(
            validate_egress("https://[::ffff:127.0.0.1]/x"),
            Err(EgressError::Blocked)
        );
    }

    #[test]
    fn every_spelling_of_a_blocked_ip_is_blocked() {
        // Each of these is the host reqwest connects to (WHATWG parsing).
        for url in [
            "https://2130706433/",                 // 127.0.0.1 as one number
            "https://127.1/",                      // short form
            "https://0x7f.0.0.1/",                 // hex octet
            "https://0177.0.0.1/",                 // octal octet
            "https://2852039166/latest/meta-data", // 169.254.169.254
            "https://0xa9fea9fe/latest/meta-data", // 169.254.169.254 in hex
            "https://127.0.0.1\\@example.com/",    // `\` ends the host
            "https://localhost./",                 // trailing dot
            "HTTPS://LOCALHOST/",                  // case
            "https://[0:0:0:0:0:ffff:7f00:1]/",    // v4-mapped, long form
        ] {
            assert_eq!(validate_egress(url), Err(EgressError::Blocked), "{url}");
        }
    }

    #[test]
    fn a_url_that_does_not_parse_is_refused() {
        assert_eq!(validate_egress("https://"), Err(EgressError::NoHost));
        assert_eq!(validate_egress("not a url"), Err(EgressError::NoHost));
    }

    #[test]
    fn userinfo_and_port_do_not_hide_the_host() {
        assert_eq!(
            validate_egress("https://user:pass@127.0.0.1:9000/x"),
            Err(EgressError::Blocked)
        );
    }
}
