//! The DNS/MX pre-check of ADR 0041: the adapter behind `seiva-mail`'s port.
//!
//! [`seiva_mail::precheck`] states what a verdict means and what a message does
//! with one. This crate is the half that asks DNS, and the three decisions the
//! port documents are decisions this crate has to get right, because each one is
//! a way to lose legitimate mail:
//!
//! - **A domain with no `MX` still accepts mail.** RFC 5321 §5.1 makes a
//!   domain's `A`/`AAAA` record its implicit mail exchanger. So a `NODATA`
//!   answer to the `MX` question is not a refusal — it sends the check on to the
//!   address records, exactly as a relay would.
//! - **A lookup that did not answer is not a "no".** A timeout, a `SERVFAIL` or
//!   a `REFUSED` says the resolver was unreachable, not that the domain was. It
//!   is [`DomainVerdict::Unknown`], and the port lets the message through on it.
//! - **`NXDOMAIN` is a "no".** It is the one authoritative answer that the name
//!   does not exist, and a name that does not exist cannot ever accept mail.
//!
//! # The egress guard is part of the verdict
//!
//! A domain whose exchanger resolves into a blocked range — loopback,
//! link-local, RFC 1918, the cloud metadata address — is
//! [`Undeliverable`](DomainVerdict::Undeliverable), not deliverable. An
//! attacker who controls a recipient domain's DNS otherwise gets the framework
//! to open an SMTP connection to an address inside the deployment, which is the
//! mail-shaped version of the vector ADR 0045 exists for.
//!
//! That is a deliberate trade and it is the owner's: a deployment whose internal
//! relay is reached by a name resolving to `10.x` will have its mail to that
//! domain refused. The alternative — a guard with an "except this one" switch —
//! is how a guard becomes a suggestion, and ADR 0045's own "an allowlisted host
//! in a blocked range is still refused" says the same thing one layer down.
//!
//! The check uses only [`EgressPolicy::check_ip`], so nothing here depends on
//! the resolve-and-pin slice of ADR 0045, and this crate links no second
//! resolver through it.
//!
//! # What this crate does not do
//!
//! It does not verify the mailbox. `seiva-mail` refuses to say anything about a
//! recipient for the reason its `public_reason` documents — an address a probe
//! can confirm or deny is an account enumeration oracle — and a domain's
//! existence is public DNS, which is why naming the *domain* is safe and naming
//! the mailbox would not be.
//!
//! It also opens no SMTP connection: the question "will this relay accept this
//! message" is the relay's to answer, and `seiva-mail-smtp` asks it.

#![forbid(unsafe_code)]

use std::net::IpAddr;
use std::sync::Arc;

use async_trait::async_trait;
use hickory_resolver::net::{DnsError, NetError};
use hickory_resolver::proto::op::ResponseCode;
use hickory_resolver::proto::rr::{RData, Record};
use hickory_resolver::{Resolver, TokioResolver};
use seiva::egress::EgressPolicy;
use seiva_mail::precheck::{normalise_domain, DomainVerdict, MxPreCheck};

/// Why a DNS question came back with no usable answer.
///
/// The whole point of this type is that the three are **not** interchangeable:
/// one of them is a refusal, one of them sends the check somewhere else, and one
/// of them is silence. Collapsing them is how a pre-check starts rejecting mail
/// for a resolver's bad afternoon.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum NoAnswer {
    /// `NXDOMAIN`: authoritative, and the name does not exist at all.
    NoSuchName,
    /// `NODATA`: the name exists and carries no record of the type asked for.
    NoRecords,
    /// The lookup did not answer: a timeout, a `SERVFAIL`, a `REFUSED`, a
    /// resolver that is not there.
    Unavailable,
}

/// The two questions this pre-check asks DNS.
///
/// A trait rather than a direct call so the policy above it can be proved
/// without a network, a DNS server, or a name somebody has to keep pointed at a
/// blocked address. It is private: it is not a boundary a product composes, it
/// is the seam between this crate's policy and this crate's resolver.
#[async_trait]
trait DnsQueries: Send + Sync {
    /// The exchangers `domain` publishes, lower-cased and without the root dot.
    /// An `MX` whose exchange is the root — RFC 7505's null MX — comes back as
    /// an empty string, because that is what dropping the dot leaves and because
    /// the policy has to see it.
    async fn mail_exchangers(&self, domain: &str) -> Result<Vec<String>, NoAnswer>;

    /// Every address `host` resolves to.
    async fn addresses(&self, host: &str) -> Result<Vec<IpAddr>, NoAnswer>;
}

/// The verdict for one domain, given the answers and the egress policy.
///
/// Split out from the resolver so the decisions are testable. Every `return` in
/// here is one of the ways a pre-check can be wrong.
async fn verdict_for(dns: &dyn DnsQueries, policy: &EgressPolicy, domain: &str) -> DomainVerdict {
    let domain = normalise_domain(domain);
    if domain.is_empty() {
        // Not reachable through `seiva_mail::Address`, which refuses an empty
        // domain before a message exists. Answered rather than asked, because a
        // query for the root zone's `MX` is a question about the internet.
        return DomainVerdict::Undeliverable;
    }

    let exchangers = match dns.mail_exchangers(&domain).await {
        Ok(hosts) => match usable_exchangers(hosts, &domain) {
            Some(hosts) => hosts,
            None => return DomainVerdict::Undeliverable,
        },
        // The domain does not exist. Nothing else to ask.
        Err(NoAnswer::NoSuchName) => return DomainVerdict::Undeliverable,
        // RFC 5321 §5.1: no `MX` means the address record is the exchanger.
        Err(NoAnswer::NoRecords) => vec![domain.clone()],
        Err(NoAnswer::Unavailable) => return DomainVerdict::Unknown,
    };

    let mut reachable = false;
    for host in &exchangers {
        match dns.addresses(host).await {
            Ok(addresses) => {
                for address in &addresses {
                    if policy.check_ip(*address).is_err() {
                        // One blocked address refuses the domain, for the reason
                        // ADR 0045 gives: there is no safe way to use half of an
                        // answer that points partly inside.
                        return DomainVerdict::Undeliverable;
                    }
                }
                reachable |= !addresses.is_empty();
            }
            // An exchanger that does not resolve is one a relay could not use
            // either; the next one may still work.
            Err(NoAnswer::NoSuchName | NoAnswer::NoRecords) => {}
            // Silence about any exchanger is silence about the domain: refusing
            // now would turn a DNS blip into a bounce.
            Err(NoAnswer::Unavailable) => return DomainVerdict::Unknown,
        }
    }

    if reachable {
        DomainVerdict::Deliverable
    } else {
        // Every exchanger answered, and none of them has an address. There is
        // nowhere to connect, which is as permanent as a missing domain.
        DomainVerdict::Undeliverable
    }
}

/// The exchangers worth asking for addresses, or `None` when the domain has
/// said it accepts no mail at all.
///
/// RFC 7505: a single `MX` pointing at the root means "this domain does not
/// accept mail", and a sender that tries anyway is wasting a connection per
/// attempt on a domain that published, in DNS, that it never wanted one.
///
/// A null MX **alongside** other exchangers is malformed — RFC 7505 §3 forbids
/// it — and is treated as the other exchangers say. A broken zone is not a
/// statement, and guessing which half of it was meant is how a pre-check drops
/// mail a relay would have delivered.
///
/// An `Ok` answer carrying no records at all is the `NODATA` case arriving by
/// another route, so it falls back to the implicit exchanger too.
fn usable_exchangers(hosts: Vec<String>, domain: &str) -> Option<Vec<String>> {
    if hosts.is_empty() {
        return Some(vec![domain.to_owned()]);
    }
    let named: Vec<String> = hosts
        .iter()
        .filter(|host| !host.is_empty())
        .cloned()
        .collect();
    if named.is_empty() {
        return None;
    }
    Some(named)
}

/// `seiva-mail`'s DNS pre-check, over the system resolver.
///
/// The system configuration — `/etc/resolv.conf`, `/etc/hosts`, the search
/// domains — is what answers, because a pre-check that resolved differently from
/// the relay would refuse mail the relay could have sent. That is the same
/// argument `seiva::egress` makes for using the client's own URL parser.
///
/// Cheap to clone: the resolver and the policy are behind one `Arc`, and the
/// resolver carries its own cache, so a worker that checks a thousand messages
/// shares one.
#[derive(Clone)]
pub struct DnsPreCheck {
    inner: Arc<Inner>,
}

struct Inner {
    resolver: TokioResolver,
    policy: EgressPolicy,
}

impl std::fmt::Debug for DnsPreCheck {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // The resolver is not `Debug`, and printing a nameserver list in a log
        // line is not what a reader of this type wants anyway.
        f.debug_struct("DnsPreCheck").finish_non_exhaustive()
    }
}

impl DnsPreCheck {
    /// Read the system resolver configuration and build the check.
    ///
    /// `policy` is applied to every address an exchanger resolves to; see the
    /// [module documentation](self) for why a blocked address makes the domain
    /// undeliverable rather than unknown.
    ///
    /// # Errors
    ///
    /// When the system resolver configuration cannot be read. That is a
    /// start-up failure on purpose: a check built on a resolver that was never
    /// configured answers [`DomainVerdict::Unknown`] for every domain, which is
    /// a pre-check that is silently off.
    pub fn from_system_config(policy: EgressPolicy) -> Result<Self, NetError> {
        let resolver = Resolver::builder_tokio()?.build()?;
        Ok(Self {
            inner: Arc::new(Inner { resolver, policy }),
        })
    }

    /// The policy this check applies to a resolved exchanger.
    #[must_use]
    pub fn policy(&self) -> &EgressPolicy {
        &self.inner.policy
    }
}

#[async_trait]
impl MxPreCheck for DnsPreCheck {
    async fn check_domain(&self, domain: &str) -> DomainVerdict {
        verdict_for(&*self.inner, &self.inner.policy, domain).await
    }
}

/// The exchange names of an `MX` answer, lowest preference first.
///
/// Lowest first because that is the order a relay tries them in, and because
/// this check's own order is visible in what it asks DNS: a backup exchanger
/// resolving into a blocked range must be refused whether it was asked first or
/// last, and the only way to say that is to know which it was.
///
/// `sort_by_key` is stable, so equal preferences keep the order the answer
/// arrived in — which is the answer's own order, not a reordering of it.
///
/// Records of another type are dropped: a resolver may return a `CNAME` or an
/// `RRSIG` in the same answer, and neither is an exchanger.
fn exchangers_in_preference_order(answers: &[Record]) -> Vec<String> {
    let mut records: Vec<(u16, String)> = answers
        .iter()
        .filter_map(|record| match &record.data {
            RData::MX(mx) => Some((mx.preference, normalise_domain(&mx.exchange.to_ascii()))),
            _ => None,
        })
        .collect();
    records.sort_by_key(|(preference, _)| *preference);
    records.into_iter().map(|(_, host)| host).collect()
}

/// What `NetError` says about the domain, as opposed to about the network.
///
/// Only one shape of it is news about the name: `NoRecordsFound`, and then only
/// its response code tells `NXDOMAIN` from `NODATA`. Everything else —
/// `ResponseCode(SERVFAIL)`, `ResponseCode(REFUSED)`, `Timeout`, `Io`, `Busy`,
/// `NoConnections` — is the resolver's problem, and the port's word for the
/// resolver's problem is `Unknown`.
fn no_answer(error: &NetError) -> NoAnswer {
    match error {
        NetError::Dns(DnsError::NoRecordsFound(no_records)) => {
            if no_records.response_code == ResponseCode::NXDomain {
                NoAnswer::NoSuchName
            } else {
                NoAnswer::NoRecords
            }
        }
        _ => NoAnswer::Unavailable,
    }
}

#[async_trait]
impl DnsQueries for Inner {
    async fn mail_exchangers(&self, domain: &str) -> Result<Vec<String>, NoAnswer> {
        match self.resolver.mx_lookup(domain).await {
            Ok(lookup) => Ok(exchangers_in_preference_order(lookup.answers())),
            Err(error) => Err(no_answer(&error)),
        }
    }

    async fn addresses(&self, host: &str) -> Result<Vec<IpAddr>, NoAnswer> {
        match self.resolver.lookup_ip(host).await {
            Ok(lookup) => Ok(lookup.iter().collect()),
            Err(error) => Err(no_answer(&error)),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use hickory_resolver::proto::rr::Name;
    use std::collections::BTreeMap;
    use std::sync::Mutex;

    /// A table of answers, and the questions it was asked.
    #[derive(Default)]
    struct Zone {
        mx: BTreeMap<String, Result<Vec<String>, NoAnswer>>,
        ips: BTreeMap<String, Result<Vec<IpAddr>, NoAnswer>>,
        asked: Mutex<Vec<String>>,
    }

    impl Zone {
        fn new() -> Self {
            Self::default()
        }

        fn mx(mut self, domain: &str, exchangers: &[&str]) -> Self {
            self.mx.insert(
                domain.to_owned(),
                Ok(exchangers.iter().map(|&h| h.to_owned()).collect()),
            );
            self
        }

        fn mx_err(mut self, domain: &str, why: NoAnswer) -> Self {
            self.mx.insert(domain.to_owned(), Err(why));
            self
        }

        fn ips(mut self, host: &str, addresses: &[&str]) -> Self {
            self.ips.insert(
                host.to_owned(),
                Ok(addresses
                    .iter()
                    .map(|a| a.parse().expect("a literal address in a test"))
                    .collect()),
            );
            self
        }

        fn ips_err(mut self, host: &str, why: NoAnswer) -> Self {
            self.ips.insert(host.to_owned(), Err(why));
            self
        }

        fn asked(&self) -> Vec<String> {
            self.asked.lock().expect("the asked lock").clone()
        }
    }

    #[async_trait]
    impl DnsQueries for Zone {
        async fn mail_exchangers(&self, domain: &str) -> Result<Vec<String>, NoAnswer> {
            self.asked
                .lock()
                .expect("the asked lock")
                .push(format!("MX {domain}"));
            // A name the table does not carry does not exist. A double that
            // answered "deliverable" for the unexpected would hide the test that
            // was never written.
            self.mx
                .get(domain)
                .cloned()
                .unwrap_or(Err(NoAnswer::NoSuchName))
        }

        async fn addresses(&self, host: &str) -> Result<Vec<IpAddr>, NoAnswer> {
            self.asked
                .lock()
                .expect("the asked lock")
                .push(format!("A {host}"));
            self.ips
                .get(host)
                .cloned()
                .unwrap_or(Err(NoAnswer::NoSuchName))
        }
    }

    fn policy() -> EgressPolicy {
        EgressPolicy::https_only()
    }

    async fn verdict(zone: &Zone, domain: &str) -> DomainVerdict {
        verdict_for(zone, &policy(), domain).await
    }

    #[tokio::test]
    async fn a_domain_with_an_mx_that_resolves_publicly_is_deliverable() {
        let zone = Zone::new()
            .mx("example.com", &["mail.example.com"])
            .ips("mail.example.com", &["93.184.216.34"]);

        assert_eq!(
            verdict(&zone, "example.com").await,
            DomainVerdict::Deliverable
        );
        assert_eq!(
            zone.asked(),
            vec!["MX example.com".to_owned(), "A mail.example.com".to_owned()],
            "the exchanger is what gets resolved, not the domain"
        );
    }

    #[tokio::test]
    async fn a_domain_that_does_not_exist_is_undeliverable() {
        let zone = Zone::new().mx_err("gone.example", NoAnswer::NoSuchName);

        assert_eq!(
            verdict(&zone, "gone.example").await,
            DomainVerdict::Undeliverable
        );
        assert_eq!(
            zone.asked(),
            vec!["MX gone.example".to_owned()],
            "NXDOMAIN ends it: there is nothing to ask about an address"
        );
    }

    #[tokio::test]
    async fn a_domain_with_no_mx_falls_back_to_its_address_record() {
        // RFC 5321 §5.1. Getting this wrong refuses every small domain that
        // publishes only an A record, and the refusal looks exactly like a typo.
        let zone = Zone::new()
            .mx_err("small.example", NoAnswer::NoRecords)
            .ips("small.example", &["93.184.216.34"]);

        assert_eq!(
            verdict(&zone, "small.example").await,
            DomainVerdict::Deliverable
        );
        assert_eq!(
            zone.asked(),
            vec!["MX small.example".to_owned(), "A small.example".to_owned()],
            "the implicit exchanger is the domain itself"
        );
    }

    #[tokio::test]
    async fn an_mx_answer_carrying_no_records_also_falls_back() {
        // `NODATA` arriving as an empty `Ok` rather than as an error. Both
        // routes exist in practice, and only one of them had a test.
        let zone = Zone::new()
            .mx("small.example", &[])
            .ips("small.example", &["93.184.216.34"]);

        assert_eq!(
            verdict(&zone, "small.example").await,
            DomainVerdict::Deliverable
        );
    }

    #[tokio::test]
    async fn a_resolver_that_did_not_answer_is_unknown_and_not_a_refusal() {
        let zone = Zone::new().mx_err("example.com", NoAnswer::Unavailable);

        assert_eq!(verdict(&zone, "example.com").await, DomainVerdict::Unknown);
    }

    #[tokio::test]
    async fn a_resolver_that_went_quiet_on_the_address_is_also_unknown() {
        // The MX answered and the address lookup did not. Silence about any
        // exchanger is silence about the domain.
        let zone = Zone::new()
            .mx("example.com", &["mail.example.com"])
            .ips_err("mail.example.com", NoAnswer::Unavailable);

        assert_eq!(verdict(&zone, "example.com").await, DomainVerdict::Unknown);
    }

    #[tokio::test]
    async fn an_exchanger_resolving_into_a_blocked_range_makes_the_domain_undeliverable() {
        // The owner's decision, and the reason this crate depends on
        // `seiva::egress` at all: otherwise a recipient domain whose DNS an
        // attacker controls gets the framework to open SMTP to an address
        // inside the deployment.
        let zone = Zone::new()
            .mx("evil.example", &["mail.evil.example"])
            .ips("mail.evil.example", &["127.0.0.1"]);

        assert_eq!(
            verdict(&zone, "evil.example").await,
            DomainVerdict::Undeliverable
        );
    }

    #[tokio::test]
    async fn one_blocked_address_among_good_ones_refuses_the_domain() {
        let zone = Zone::new()
            .mx("evil.example", &["mail.evil.example"])
            .ips("mail.evil.example", &["93.184.216.34", "10.1.2.3"]);

        assert_eq!(
            verdict(&zone, "evil.example").await,
            DomainVerdict::Undeliverable
        );
    }

    #[tokio::test]
    async fn the_metadata_address_behind_an_exchanger_is_refused_too() {
        let zone = Zone::new()
            .mx("evil.example", &["mail.evil.example"])
            .ips("mail.evil.example", &["169.254.169.254"]);

        assert_eq!(
            verdict(&zone, "evil.example").await,
            DomainVerdict::Undeliverable
        );
    }

    #[tokio::test]
    async fn a_second_exchanger_is_tried_when_the_first_has_no_address() {
        // A zone with a stale backup MX is common, and refusing on it would
        // bounce mail every other relay delivers.
        let zone = Zone::new()
            .mx("example.com", &["stale.example.com", "mail.example.com"])
            .mx_err("stale.example.com", NoAnswer::NoSuchName)
            .ips("mail.example.com", &["93.184.216.34"]);

        assert_eq!(
            verdict(&zone, "example.com").await,
            DomainVerdict::Deliverable
        );
        assert_eq!(
            zone.asked(),
            vec![
                "MX example.com".to_owned(),
                "A stale.example.com".to_owned(),
                "A mail.example.com".to_owned(),
            ]
        );
    }

    #[tokio::test]
    async fn a_blocked_second_exchanger_still_refuses_the_domain() {
        // The one that matters: a good first answer must not let the walk stop.
        let zone = Zone::new()
            .mx("example.com", &["mail.example.com", "inside.example.com"])
            .ips("mail.example.com", &["93.184.216.34"])
            .ips("inside.example.com", &["10.1.2.3"]);

        assert_eq!(
            verdict(&zone, "example.com").await,
            DomainVerdict::Undeliverable
        );
    }

    #[tokio::test]
    async fn a_domain_whose_every_exchanger_has_no_address_is_undeliverable() {
        let zone = Zone::new()
            .mx("example.com", &["mail.example.com"])
            .ips("mail.example.com", &[]);

        assert_eq!(
            verdict(&zone, "example.com").await,
            DomainVerdict::Undeliverable
        );
    }

    #[tokio::test]
    async fn a_null_mx_is_a_domain_saying_it_accepts_no_mail() {
        // RFC 7505: a single `MX` at the root. Dropping the trailing dot leaves
        // the empty string, which is what the policy sees.
        let zone = Zone::new().mx("nomail.example", &[""]);

        assert_eq!(
            verdict(&zone, "nomail.example").await,
            DomainVerdict::Undeliverable
        );
        assert_eq!(
            zone.asked(),
            vec!["MX nomail.example".to_owned()],
            "a null MX costs one query and no address lookup"
        );
    }

    #[tokio::test]
    async fn a_null_mx_beside_a_real_one_is_malformed_and_the_real_one_wins() {
        // RFC 7505 §3 forbids the combination, so the zone is broken. Guessing
        // which half was meant is how a pre-check drops mail a relay delivers.
        let zone = Zone::new()
            .mx("broken.example", &["", "mail.broken.example"])
            .ips("mail.broken.example", &["93.184.216.34"]);

        assert_eq!(
            verdict(&zone, "broken.example").await,
            DomainVerdict::Deliverable
        );
    }

    #[tokio::test]
    async fn the_domain_is_normalised_before_it_is_asked_about() {
        let zone = Zone::new()
            .mx("example.com", &["mail.example.com"])
            .ips("mail.example.com", &["93.184.216.34"]);

        assert_eq!(
            verdict(&zone, "EXAMPLE.COM.").await,
            DomainVerdict::Deliverable
        );
        assert_eq!(
            zone.asked().first().map(String::as_str),
            Some("MX example.com"),
            "the resolver is asked the name a relay would ask"
        );
    }

    fn mx_record(preference: u16, exchange: &str) -> Record {
        use hickory_resolver::proto::rr::rdata::MX;
        let owner = Name::from_ascii("example.com.").expect("a name");
        let exchange = Name::from_ascii(exchange).expect("an exchange name");
        Record::from_rdata(owner, 300, RData::MX(MX::new(preference, exchange)))
    }

    fn no_records(response_code: ResponseCode) -> NetError {
        use hickory_resolver::net::NoRecords;
        use hickory_resolver::proto::op::Query;
        use hickory_resolver::proto::rr::RecordType;
        let query = Query::query(
            Name::from_ascii("example.com.").expect("a name"),
            RecordType::MX,
        );
        NetError::Dns(DnsError::NoRecordsFound(NoRecords::new(
            query,
            response_code,
        )))
    }

    #[test]
    fn nxdomain_is_the_one_answer_that_means_the_name_does_not_exist() {
        assert_eq!(
            no_answer(&no_records(ResponseCode::NXDomain)),
            NoAnswer::NoSuchName
        );
    }

    #[test]
    fn nodata_says_the_name_exists_and_sends_the_check_to_the_address_record() {
        // Same error shape as `NXDOMAIN`, different response code — and reading
        // only the shape is how a pre-check starts refusing every domain that
        // publishes an A record and no MX.
        assert_eq!(
            no_answer(&no_records(ResponseCode::NoError)),
            NoAnswer::NoRecords
        );
    }

    #[test]
    fn servfail_and_refused_are_the_resolvers_problem_and_not_the_domains() {
        // These arrive as `ResponseCode`, not as `NoRecordsFound`: the resolver
        // answered, and what it answered was that it would not answer.
        for code in [ResponseCode::ServFail, ResponseCode::Refused] {
            assert_eq!(
                no_answer(&NetError::Dns(DnsError::ResponseCode(code))),
                NoAnswer::Unavailable,
                "{code:?}"
            );
        }
        assert_eq!(no_answer(&NetError::Timeout), NoAnswer::Unavailable);
        assert_eq!(no_answer(&NetError::NoConnections), NoAnswer::Unavailable);
    }

    #[test]
    fn the_exchangers_come_back_lowest_preference_first() {
        // DNS answers in no order, and a relay tries the lowest preference
        // first. Reading them in arrival order would make this check ask about a
        // backup exchanger before the primary one.
        let answers = [
            mx_record(50, "backup.example.com."),
            mx_record(10, "mail.example.com."),
            mx_record(20, "second.example.com."),
        ];

        assert_eq!(
            exchangers_in_preference_order(&answers),
            vec![
                "mail.example.com".to_owned(),
                "second.example.com".to_owned(),
                "backup.example.com".to_owned(),
            ]
        );
    }

    #[test]
    fn equal_preferences_keep_the_order_the_answer_arrived_in() {
        let answers = [
            mx_record(10, "b.example.com."),
            mx_record(10, "a.example.com."),
        ];

        assert_eq!(
            exchangers_in_preference_order(&answers),
            vec!["b.example.com".to_owned(), "a.example.com".to_owned()],
            "the sort is stable; it does not invent an alphabetical order DNS never gave"
        );
    }

    #[test]
    fn a_record_that_is_not_an_mx_is_not_an_exchanger() {
        // A resolver may put a CNAME or an RRSIG in the same answer.
        use hickory_resolver::proto::rr::rdata::CNAME;
        let owner = Name::from_ascii("example.com.").expect("a name");
        let alias = Name::from_ascii("elsewhere.example.com.").expect("a name");
        let answers = [
            Record::from_rdata(owner, 300, RData::CNAME(CNAME(alias))),
            mx_record(10, "mail.example.com."),
        ];

        assert_eq!(
            exchangers_in_preference_order(&answers),
            vec!["mail.example.com".to_owned()]
        );
    }

    #[test]
    fn a_null_mx_arrives_as_the_empty_string() {
        // The bridge between the wire and the policy: RFC 7505's root exchange
        // is what `usable_exchangers` has to recognise, and this is the only
        // thing that proves the two halves agree on its spelling.
        let answers = [mx_record(0, ".")];

        assert_eq!(
            exchangers_in_preference_order(&answers),
            vec![String::new()]
        );
        assert_eq!(
            usable_exchangers(exchangers_in_preference_order(&answers), "nomail.example"),
            None
        );
    }

    #[tokio::test]
    async fn an_empty_domain_is_answered_rather_than_asked() {
        let zone = Zone::new();

        assert_eq!(verdict(&zone, ".").await, DomainVerdict::Undeliverable);
        assert!(
            zone.asked().is_empty(),
            "a query for the root zone's MX is a question about the internet"
        );
    }
}
