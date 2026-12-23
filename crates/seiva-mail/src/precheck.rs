//! The optional DNS/MX pre-check (ADR 0041).
//!
//! A recipient domain that does not exist cannot ever accept mail. Without a
//! pre-check the message is enqueued, claimed by a worker, handed to the relay,
//! refused, and retried until the attempt budget runs out — so a single typo in
//! a domain costs the relay a connection per attempt and the queue a job that
//! was never going to land. The Decision's words for this are "a bad recipient
//! domain fails fast instead of churning retries".
//!
//! This module is the **port and the policy**. It links no resolver and no
//! runtime: `seiva-mail` takes `tokio` with `default-features = false` and a
//! real resolver would undo that, so the resolver is an adapter crate of its
//! own, outside the workspace, with its own lockfile and CI job — the shape
//! `seiva-mail-smtp` already has for `lettre`.
//!
//! # Three decisions, each one a way to lose legitimate mail
//!
//! **A domain with no `MX` record still accepts mail.** RFC 5321 §5.1: when a
//! domain has no `MX`, its `A`/`AAAA` record is the implicit mail exchanger. A
//! pre-check that demands an `MX` refuses every domain that publishes only an
//! address record — which is a large number of small domains — and does it
//! silently, because the refusal looks exactly like a typo. [`DomainVerdict`]
//! therefore has no "no MX" state: a domain reachable either way is
//! [`Deliverable`](DomainVerdict::Deliverable).
//!
//! **A lookup that did not answer is not a "no".** A timeout, a `SERVFAIL` or a
//! `REFUSED` says nothing about the domain — it says the resolver was not
//! reachable. Treating that as undeliverable turns a DNS blip into a wall of
//! rejected sign-up mails. [`DomainVerdict::Unknown`] is the state for it, and
//! [`check_recipients`] **lets the message through** on it: the durable queue of
//! ADR 0034 exists precisely to survive a transient failure, so the retry
//! machinery is a better place for it than the caller's request.
//!
//! That choice makes the pre-check **fail-open**: a misconfigured or dead
//! resolver answers `Unknown` for everything, and a pre-check that answers
//! `Unknown` for everything is a pre-check that is off. That is the safe
//! direction for mail — mail gets delivered rather than dropped — but it means
//! a broken resolver is invisible here. An adapter that wants it to be visible
//! reports it through its own metrics, not through this port.
//!
//! **One domain, one lookup.** A message to five addresses at one domain asks
//! the resolver once: [`check_recipients`] folds the recipients to distinct
//! domains, lowercased, so `a@example.com` and `b@EXAMPLE.COM` are the same
//! name — which they are, to DNS.
//!
//! [`normalise_domain`] also trims a root dot, and that half is **unreachable
//! from an `Address`**: measured, `Address::new` refuses a domain ending in a
//! dot outright ("a leading or trailing dot is never legal anywhere",
//! `address.rs`). It is kept because the function is public and the inputs that
//! are not addresses do carry one — a `StaticPreCheck` row written
//! `"example.com."`, or an adapter's own allowlist read from config.

use std::collections::BTreeSet;

use async_trait::async_trait;

use crate::{Mail, MailError};

/// What a pre-check learned about a recipient domain.
///
/// Deliberately three states and not a `bool`: the third one, [`Unknown`], is
/// what keeps a resolver outage from reading as a wall of bad addresses. See
/// the [module documentation](self) for why each exists.
///
/// [`Unknown`]: DomainVerdict::Unknown
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum DomainVerdict {
    /// The domain has a route for mail: an `MX` record, or — RFC 5321 §5.1 —
    /// an `A`/`AAAA` record and no `MX`.
    Deliverable,
    /// The domain resolved, and the answer was that nothing accepts mail
    /// there: `NXDOMAIN`, or a name that exists with neither an `MX` nor an
    /// address record. Another attempt gets the same answer.
    Undeliverable,
    /// The lookup did not answer: a timeout, a `SERVFAIL`, a `REFUSED`, or no
    /// resolver at all. Says nothing about the domain, so nothing is refused
    /// on it.
    Unknown,
}

/// Resolves a recipient domain far enough to say whether mail can reach it.
///
/// Object-safe on purpose: a composition root binds `Arc<dyn MxPreCheck>` and
/// swaps the real resolver for `testing::StaticPreCheck` without a rebuild,
/// exactly as it does for `Mailer`. Named and not linked: the double is behind
/// the `testing` feature, and an intra-doc link from here would fail the
/// `-D warnings` rustdoc build that does not enable it.
///
/// There is no `Result`: a lookup that fails **is** an answer, and it is
/// [`DomainVerdict::Unknown`]. An adapter that could return `Err` would invite
/// the caller to map an error to "undeliverable", which is the bug this whole
/// module is shaped to avoid.
#[async_trait]
pub trait MxPreCheck: Send + Sync {
    /// The verdict for one domain, already lowercased and without a root dot.
    async fn check_domain(&self, domain: &str) -> DomainVerdict;
}

/// A domain as DNS reads it: lowercased, with the root dot trimmed.
///
/// `EXAMPLE.COM.` and `example.com` are one name, so they are one lookup. The
/// same normalisation `seiva::egress` applies to a host.
#[must_use]
pub fn normalise_domain(domain: &str) -> String {
    domain.trim_end_matches('.').to_ascii_lowercase()
}

/// The distinct domains a message addresses, normalised, in recipient order.
///
/// Public because an adapter that batches lookups wants the same list, and
/// because the de-duplication is a property worth asserting on its own.
#[must_use]
pub fn recipient_domains(message: &Mail) -> Vec<String> {
    let mut seen = BTreeSet::new();
    let mut domains = Vec::new();
    for address in message.recipients() {
        let domain = normalise_domain(address.domain());
        if seen.insert(domain.clone()) {
            domains.push(domain);
        }
    }
    domains
}

/// Refuses a message that addresses a domain mail cannot reach.
///
/// Call it **before** [`enqueue_mail`](crate::enqueue_mail), or use
/// [`enqueue_mail_checked`](crate::enqueue_mail_checked), which does both.
///
/// The whole message is refused, and the error names the first undeliverable
/// domain in recipient order. Not "drop the bad recipients and send to the
/// rest": a caller that asked to tell five people and was told nothing went
/// wrong would believe five people were told.
///
/// Naming the domain is safe where naming a *mailbox* would not be. The
/// existing rule — [`MailError::public_reason`] never repeats what a relay said
/// about a recipient — guards against an account-enumeration oracle, and an
/// account is an address. A domain's existence is public DNS that the caller
/// could look up itself, so withholding it would hide the one thing that makes
/// the error actionable: which domain to go and fix.
///
/// # Errors
///
/// [`MailError::UndeliverableDomain`] naming the domain. It is **permanent** —
/// [`MailError::is_transient`] is `false` — so a `MailJobHandler` that ever saw
/// it would dead-letter rather than spend the attempt budget.
pub async fn check_recipients(check: &dyn MxPreCheck, message: &Mail) -> Result<(), MailError> {
    for domain in recipient_domains(message) {
        // An `Unknown` must not stop the walk: a resolver that cannot answer for
        // the first domain says nothing about the second, and short-circuiting
        // here would let a message through whose *second* domain is known bad.
        if check.check_domain(&domain).await == DomainVerdict::Undeliverable {
            return Err(MailError::UndeliverableDomain { domain });
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Address;
    use seiva_core::ports::Scope;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Mutex;

    struct Recording {
        verdict: DomainVerdict,
        asked: Mutex<Vec<String>>,
        calls: AtomicUsize,
    }

    impl Recording {
        fn new(verdict: DomainVerdict) -> Self {
            Self {
                verdict,
                asked: Mutex::new(Vec::new()),
                calls: AtomicUsize::new(0),
            }
        }
    }

    #[async_trait]
    impl MxPreCheck for Recording {
        async fn check_domain(&self, domain: &str) -> DomainVerdict {
            self.calls.fetch_add(1, Ordering::Relaxed);
            self.asked
                .lock()
                .expect("asked mutex")
                .push(domain.to_owned());
            self.verdict
        }
    }

    fn acme() -> Scope {
        Scope::tenant("acme").expect("acme is a valid tenant id")
    }

    fn message(recipients: &[&str]) -> Mail {
        let mut builder = Mail::builder(
            Address::new("no-reply@acme.test").expect("from"),
            acme(),
            "hello",
        )
        .text("hello");
        for recipient in recipients {
            builder = builder.to(Address::new(*recipient).expect("recipient"));
        }
        builder.build().expect("a valid message")
    }

    #[test]
    fn a_domain_is_normalised_the_way_dns_reads_it() {
        assert_eq!(normalise_domain("EXAMPLE.COM."), "example.com");
        assert_eq!(normalise_domain("example.com"), "example.com");
        assert_eq!(normalise_domain("Example.Com"), "example.com");
    }

    #[test]
    fn an_address_can_never_carry_the_root_dot_this_trims() {
        // Why the trim is not dead code and not a reachable path either: it
        // guards the domains that did NOT come from an `Address`. Pinning the
        // refusal here means a later relaxation of `check_address` shows up as
        // a failure in the module that depends on it.
        assert!(
            Address::new("a@example.com.").is_err(),
            "a trailing dot is refused by the address, so recipient_domains never trims one"
        );
        assert_eq!(normalise_domain("example.com."), "example.com");
    }

    #[tokio::test]
    async fn five_addresses_at_one_domain_ask_the_resolver_once() {
        let check = Recording::new(DomainVerdict::Deliverable);
        let mail = message(&[
            "a@example.com",
            "b@EXAMPLE.COM",
            "c@example.COM",
            "d@example.com",
            "e@Example.Com",
        ]);

        check_recipients(&check, &mail).await.expect("deliverable");

        assert_eq!(
            check.calls.load(Ordering::Relaxed),
            1,
            "one domain is one lookup, whatever the case and the root dot"
        );
        assert_eq!(&*check.asked.lock().expect("asked"), &["example.com"]);
    }

    #[tokio::test]
    async fn an_unknown_domain_does_not_stop_the_walk() {
        // The point: the FIRST domain cannot be resolved and the SECOND is known
        // bad. A pre-check that stopped at the first would enqueue the message.
        struct FirstUnknown;
        #[async_trait]
        impl MxPreCheck for FirstUnknown {
            async fn check_domain(&self, domain: &str) -> DomainVerdict {
                if domain == "unreachable.test" {
                    DomainVerdict::Unknown
                } else {
                    DomainVerdict::Undeliverable
                }
            }
        }

        let mail = message(&["a@unreachable.test", "b@gone.test"]);
        let err = check_recipients(&FirstUnknown, &mail)
            .await
            .expect_err("the second domain is undeliverable");

        assert!(
            matches!(&err, MailError::UndeliverableDomain { domain } if domain == "gone.test"),
            "got {err:?}"
        );
    }

    #[tokio::test]
    async fn the_error_names_the_first_undeliverable_domain_in_recipient_order() {
        let check = Recording::new(DomainVerdict::Undeliverable);
        let mail = message(&["a@first.test", "b@second.test"]);

        let err = check_recipients(&check, &mail)
            .await
            .expect_err("undeliverable");

        assert!(
            matches!(&err, MailError::UndeliverableDomain { domain } if domain == "first.test"),
            "got {err:?}"
        );
        assert_eq!(
            check.calls.load(Ordering::Relaxed),
            1,
            "the walk stops at the first known-bad domain"
        );
    }

    #[tokio::test]
    async fn an_unknown_verdict_lets_the_message_through() {
        let check = Recording::new(DomainVerdict::Unknown);
        let mail = message(&["a@example.com"]);

        check_recipients(&check, &mail)
            .await
            .expect("a resolver that cannot answer refuses nothing");
    }

    #[tokio::test]
    async fn a_refusal_is_permanent() {
        let check = Recording::new(DomainVerdict::Undeliverable);
        let mail = message(&["a@gone.test"]);

        let err = check_recipients(&check, &mail)
            .await
            .expect_err("undeliverable");

        assert!(
            !err.is_transient(),
            "a domain that does not exist will not exist on the next attempt"
        );
        assert_eq!(err.public_reason(), "undeliverable_domain");
    }

    #[tokio::test]
    async fn the_check_reads_bcc_too() {
        // A blind recipient is a recipient: a `Bcc` at a dead domain churns the
        // same retries as a `To` at one. Only `gone.test` is refused here, so
        // the error naming it is the proof that the `Bcc` was read at all.
        struct OnlyGone;
        #[async_trait]
        impl MxPreCheck for OnlyGone {
            async fn check_domain(&self, domain: &str) -> DomainVerdict {
                if domain == "gone.test" {
                    DomainVerdict::Undeliverable
                } else {
                    DomainVerdict::Deliverable
                }
            }
        }

        let mail = Mail::builder(
            Address::new("no-reply@acme.test").expect("from"),
            acme(),
            "hello",
        )
        .text("hello")
        .to(Address::new("seen@example.com").expect("to"))
        .bcc(Address::new("blind@gone.test").expect("bcc"))
        .build()
        .expect("a valid message");

        assert_eq!(
            recipient_domains(&mail),
            vec!["example.com", "gone.test"],
            "a Bcc domain is a recipient domain"
        );

        let err = check_recipients(&OnlyGone, &mail)
            .await
            .expect_err("the bcc domain is undeliverable");
        assert!(
            matches!(&err, MailError::UndeliverableDomain { domain } if domain == "gone.test"),
            "got {err:?}"
        );
    }
}
