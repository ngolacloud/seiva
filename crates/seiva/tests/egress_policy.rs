//! What the shared egress guard refuses, and what it deliberately does not see.
//!
//! The spelling tests are the point of the whole crate. A guard that reads a host
//! differently from the client that dials it is not a guard but a second opinion:
//! `https://2130706433/`, `https://0x7f.0.0.1/`, `https://127.1/` and
//! `https://127.0.0.1\@example.com/` all reach 127.0.0.1, and only the WHATWG
//! parser — the one `reqwest` uses — agrees with the client about that.

#![cfg(feature = "egress")]

use std::net::IpAddr;

use seiva::egress::{EgressError, EgressPolicy};

#[test]
fn a_public_https_destination_passes() {
    let policy = EgressPolicy::https_only();
    assert_eq!(policy.check_url("https://hooks.example.com/ingest"), Ok(()));
    // A public IP literal is a legitimate destination.
    assert_eq!(policy.check_url("https://93.184.216.34/x"), Ok(()));
    assert_eq!(policy.check_url("https://[2606:2800:220:1::1]/x"), Ok(()));
}

#[test]
fn a_scheme_the_policy_does_not_permit_is_refused_and_named() {
    let policy = EgressPolicy::https_only();
    let error = policy
        .check_url("http://hooks.example.com/")
        .expect_err("http is not https");
    assert_eq!(
        error,
        EgressError::Scheme("http".to_owned(), "https".to_owned())
    );
    assert!(
        error.to_string().contains("http"),
        "an operator reads the scheme that was written, not a guess: {error}"
    );

    // And a policy that permits it says so.
    let plain = EgressPolicy::https_only().allow_scheme("http");
    assert_eq!(plain.check_url("http://hooks.example.com/"), Ok(()));
    // Permitting one scheme does not permit a third.
    assert!(matches!(
        plain.check_url("ftp://hooks.example.com/"),
        Err(EgressError::Scheme(..))
    ));
}

#[test]
fn the_cloud_metadata_address_is_blocked() {
    assert_eq!(
        EgressPolicy::https_only().check_url("https://169.254.169.254/latest/meta-data/"),
        Err(EgressError::Blocked)
    );
}

#[test]
fn loopback_private_and_localhost_are_blocked() {
    let policy = EgressPolicy::https_only();
    for url in [
        "https://127.0.0.1/x",
        "https://localhost/x",
        "https://api.localhost/x",
        "https://10.0.0.5/x",
        "https://192.168.1.10:8443/x",
        "https://172.16.9.9/x",
        "https://100.64.0.1/x",
        "https://0.0.0.0/x",
        "https://255.255.255.255/x",
        "https://[::1]/x",
        "https://[fe80::1]/x",
        "https://[fc00::1]/x",
    ] {
        assert_eq!(policy.check_url(url), Err(EgressError::Blocked), "{url}");
    }
}

#[test]
fn every_spelling_of_a_blocked_address_is_blocked() {
    let policy = EgressPolicy::https_only();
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
        "https://[::ffff:127.0.0.1]/x",        // v4-mapped
        "https://[0:0:0:0:0:ffff:7f00:1]/",    // v4-mapped, long form
        "https://user:pass@127.0.0.1:9000/x",  // userinfo does not hide the host
    ] {
        assert_eq!(policy.check_url(url), Err(EgressError::Blocked), "{url}");
    }
}

#[test]
fn something_that_is_not_a_url_is_refused_rather_than_ignored() {
    let policy = EgressPolicy::https_only();
    assert_eq!(policy.check_url("not a url"), Err(EgressError::Unparseable));
    assert_eq!(policy.check_url(""), Err(EgressError::Unparseable));
    // `https://` parses, and has no host.
    assert_eq!(policy.check_url("https://"), Err(EgressError::Unparseable));
}

#[test]
fn an_allowlist_narrows_and_a_denylist_wins() {
    let policy = EgressPolicy::https_only()
        .allow_host(".example.com")
        .allow_host("partner.test")
        .deny_host("internal.example.com")
        .deny_host("blocked.test");

    assert_eq!(policy.check_url("https://hooks.example.com/x"), Ok(()));
    assert_eq!(policy.check_url("https://partner.test/x"), Ok(()));
    assert_eq!(
        policy.check_url("https://elsewhere.test/x"),
        Err(EgressError::NotAllowed),
        "an allowlist is a narrowing, so everything else is out"
    );
    assert_eq!(
        policy.check_url("https://internal.example.com/x"),
        Err(EgressError::Denied),
        "and the denylist is read first, so it wins over the allowlist it sits \
         inside"
    );
    // A host that is denied and also outside the allowlist is where the ORDER
    // is observable at all: both lists refuse it, and only the order decides
    // which refusal the operator reads. "You denied this" is the answer that
    // points at the line they wrote; "it is not on the list" sends them hunting
    // for a list entry that is not the reason.
    assert_eq!(
        policy.check_url("https://blocked.test/x"),
        Err(EgressError::Denied),
        "denied beats un-allowlisted: the refusal names the rule that fired"
    );
}

#[test]
fn a_suffix_rule_matches_below_a_name_and_not_the_name_itself() {
    let policy = EgressPolicy::https_only().allow_host(".example.com");
    assert_eq!(policy.check_url("https://a.example.com/x"), Ok(()));
    assert_eq!(policy.check_url("https://a.b.example.com/x"), Ok(()));
    assert_eq!(
        policy.check_url("https://example.com/x"),
        Err(EgressError::NotAllowed),
        "`.example.com` is everything BELOW example.com; the apex is its own rule"
    );
    assert_eq!(
        policy.check_url("https://notexample.com/x"),
        Err(EgressError::NotAllowed),
        "and a suffix rule is not a string suffix — this is the bypass a bare \
         `ends_with` would open"
    );
}

#[test]
fn a_rule_is_matched_the_way_a_resolver_compares_a_name() {
    // Case and a trailing dot are the same name; so a rule written either way
    // matches a URL written either way.
    let policy = EgressPolicy::https_only().allow_host("Hooks.Example.COM.");
    assert_eq!(policy.check_url("https://hooks.example.com/x"), Ok(()));
    assert_eq!(policy.check_url("https://HOOKS.EXAMPLE.COM./x"), Ok(()));
    assert_eq!(
        policy.check_url("https://other.example.com/x"),
        Err(EgressError::NotAllowed)
    );
}

#[test]
fn an_allowlisted_host_in_a_blocked_range_is_still_refused() {
    // The whole value of this guard is that there is no supported way to turn it
    // off. Allowlisting an address does not unblock it.
    let policy = EgressPolicy::https_only()
        .allow_host("169.254.169.254")
        .allow_host("10.0.0.5");
    assert_eq!(
        policy.check_url("https://169.254.169.254/latest/meta-data/"),
        Err(EgressError::Blocked)
    );
    assert_eq!(
        policy.check_url("https://10.0.0.5/x"),
        Err(EgressError::Blocked)
    );
}

#[test]
fn an_address_can_be_denied_without_denying_its_range() {
    // The lists match the host as written, which is how a product refuses one
    // public address it knows is trouble.
    let policy = EgressPolicy::https_only().deny_host("93.184.216.34");
    assert_eq!(
        policy.check_url("https://93.184.216.34/x"),
        Err(EgressError::Denied)
    );
    assert_eq!(policy.check_url("https://93.184.216.35/x"), Ok(()));
}

#[test]
fn a_resolved_address_goes_through_the_same_ranges() {
    let policy = EgressPolicy::https_only();
    // This is the half `check_url` cannot do: the name says nothing, the address
    // says everything. A caller that resolves asks this.
    for blocked in [
        "127.0.0.1",
        "10.1.2.3",
        "169.254.169.254",
        "::1",
        "fc00::1",
        "::ffff:10.0.0.1",
    ] {
        let ip: IpAddr = blocked.parse().expect("an address");
        assert_eq!(policy.check_ip(ip), Err(EgressError::Blocked), "{blocked}");
    }
    for routable in ["93.184.216.34", "2606:2800:220:1::1"] {
        let ip: IpAddr = routable.parse().expect("an address");
        assert_eq!(policy.check_ip(ip), Ok(()), "{routable}");
    }
}

#[test]
fn a_name_that_resolves_into_a_blocked_range_passes_the_url_check() {
    // Documented, not an oversight: `check_url` does not resolve, so a caller
    // that stops here is still open to a name pointing inside. The test is here
    // so the limitation is a measured fact rather than a sentence in a doc
    // comment.
    //
    // `resolve::check_url_resolved` is what closes it, and
    // `tests/resolve.rs::a_name_that_resolves_into_a_blocked_range_is_refused`
    // refuses this very URL. The pair is the point: the same destination, one
    // verdict from the half that cannot see an address and another from the half
    // that can.
    assert_eq!(
        EgressPolicy::https_only().check_url("https://internal.example.com/x"),
        Ok(()),
        "a hostname is checked as written; the resolved address is check_ip's job"
    );
}

#[test]
fn a_bare_host_is_checked_without_a_url_around_it() {
    // For a destination that is not a URL and never was: an SMTP relay, an LDAP
    // server, a cache.
    let policy = EgressPolicy::https_only();

    assert_eq!(policy.check_host("smtp.example.com"), Ok(()));
    assert_eq!(policy.check_host("93.184.216.34"), Ok(()));
    assert_eq!(policy.check_host("[2606:2800:220:1::1]"), Ok(()));

    for blocked in [
        "localhost",
        "anything.localhost",
        "127.0.0.1",
        "10.1.2.3",
        "192.168.1.1",
        "169.254.169.254",
        "[::1]",
        "[::ffff:127.0.0.1]",
    ] {
        assert_eq!(
            policy.check_host(blocked),
            Err(EgressError::Blocked),
            "{blocked}"
        );
    }
}

#[test]
fn every_spelling_of_a_blocked_host_is_blocked_without_a_url_too() {
    // The point of going through the WHATWG host parser rather than writing a
    // string check: these all name 127.0.0.1, and a hand-rolled check in a
    // mailer would miss every one after the first.
    let policy = EgressPolicy::https_only();

    for spelling in [
        "127.0.0.1",
        "127.1",
        "2130706433",
        "0x7f.0.0.1",
        "0177.0.0.1",
    ] {
        assert_eq!(
            policy.check_host(spelling),
            Err(EgressError::Blocked),
            "{spelling}"
        );
    }
}

#[test]
fn the_two_doors_give_the_same_answer() {
    // `check_url` and `check_host` run the same function after the scheme — this
    // is what says so. A host refused through one door and allowed through the
    // other is the bypass that having two entry points invites.
    let policy = EgressPolicy::https_only()
        .deny_host("denied.example.com")
        .allow_host(".example.com");

    for host in [
        "hooks.example.com",
        "denied.example.com",
        "elsewhere.test",
        "localhost",
        "127.0.0.1",
        "93.184.216.34",
        "2130706433",
    ] {
        let through_url = policy.check_url(&format!("https://{host}/path"));
        let bare = policy.check_host(host);
        assert_eq!(through_url, bare, "{host}");
    }
}

#[test]
fn the_lists_apply_to_a_bare_host_as_well() {
    let denied = EgressPolicy::https_only().deny_host("relay.example.com");
    assert_eq!(
        denied.check_host("relay.example.com"),
        Err(EgressError::Denied)
    );
    assert_eq!(denied.check_host("other.example.com"), Ok(()));

    let narrow = EgressPolicy::https_only().allow_host(".example.com");
    assert_eq!(narrow.check_host("relay.example.com"), Ok(()));
    assert_eq!(
        narrow.check_host("relay.elsewhere.test"),
        Err(EgressError::NotAllowed)
    );
}

#[test]
fn an_allowlisted_bare_host_in_a_blocked_range_is_still_refused() {
    // The crate's own rule, through the new door: there is no supported way to
    // turn the guard off, and an SMTP relay is exactly where somebody would try.
    let policy = EgressPolicy::https_only().allow_host("10.1.2.3");
    assert_eq!(policy.check_host("10.1.2.3"), Err(EgressError::Blocked));
}

#[test]
fn a_host_with_a_port_stuck_to_it_is_not_a_host() {
    // `check_host` takes one thing and `relay.example.com:587` is two. Refused
    // rather than read as a domain called `relay.example.com:587`, which would
    // match no rule and pass.
    let policy = EgressPolicy::https_only();
    assert_eq!(
        policy.check_host("relay.example.com:587"),
        Err(EgressError::Unparseable)
    );
    assert_eq!(
        policy.check_host("127.0.0.1:25"),
        Err(EgressError::Unparseable),
        "and a blocked address with a port must not slip through as unparseable-but-fine"
    );
}

#[test]
fn an_empty_bare_host_is_no_host() {
    let policy = EgressPolicy::https_only();
    assert_eq!(policy.check_host(""), Err(EgressError::NoHost));
    assert_eq!(policy.check_host("   "), Err(EgressError::NoHost));
    assert_eq!(policy.check_host("."), Err(EgressError::NoHost));
}

// ---------------------------------------------------------------------------
// Address ranges on the lists (ADR 0045, F1b).
//
// A rule judges the identity it is about: a host rule the host as written, a
// range an address. Most of what follows is about where each one is **silent**,
// because that is the half a reader gets wrong and the half an implementation
// gets wrong in the unsafe direction.
//
// Every "public" address below is in 93.184.216.0/24 or is 151.101.1.1, and
// that is not decoration: see `the_documentation_ranges_are_blocked_so_a_test`
// `_cannot_use_them_as_public` at the end. The first draft of these tests used
// 203.0.113.0/24 and five of them failed with `Blocked` before they could test
// anything.
// ---------------------------------------------------------------------------

fn cidr(text: &str) -> seiva::egress::Cidr {
    text.parse().expect("a range a test wrote")
}

fn ip(text: &str) -> IpAddr {
    text.parse().expect("an address a test wrote")
}

#[test]
fn a_denied_range_refuses_every_address_in_it() {
    // The entry `deny_host` could not write. One call, and a whole range.
    let policy = EgressPolicy::https_only().deny_cidr(cidr("93.184.216.0/24"));
    assert_eq!(
        policy.check_url("https://93.184.216.5/x"),
        Err(EgressError::Denied),
        "a literal inside the range"
    );
    assert_eq!(
        policy.check_host("93.184.216.200"),
        Err(EgressError::Denied),
        "and through the bare-host door"
    );
    assert_eq!(
        policy.check_ip(ip("93.184.216.1")),
        Err(EgressError::Denied),
        "and against a resolved address"
    );
    assert_eq!(
        policy.check_url("https://93.184.217.5/x"),
        Ok(()),
        "one range over is untouched"
    );
}

#[test]
fn a_host_rule_says_nothing_about_a_resolved_address_and_a_range_does() {
    // This asymmetry is the whole reason F1b exists, so it is asserted rather
    // than described. `deny_host` matches the host **as written**; a resolved
    // address was never written anywhere, so the host rule cannot see it. Before
    // ranges were on the lists there was no entry that could, and
    // `seiva::mail::dns` — which calls nothing but `check_ip` — therefore received
    // nothing at all from a deployment's denylist.
    let by_name = EgressPolicy::https_only().deny_host("93.184.216.34");
    assert_eq!(
        by_name.check_url("https://93.184.216.34/x"),
        Err(EgressError::Denied),
        "the host as written is refused"
    );
    assert_eq!(
        by_name.check_ip(ip("93.184.216.34")),
        Ok(()),
        "and the same address, resolved, is not — a host rule has no address to judge"
    );

    let by_range = EgressPolicy::https_only().deny_cidr(cidr("93.184.216.34"));
    assert_eq!(
        by_range.check_url("https://93.184.216.34/x"),
        Err(EgressError::Denied),
        "a one-address range covers the written host too"
    );
    assert_eq!(
        by_range.check_ip(ip("93.184.216.34")),
        Err(EgressError::Denied),
        "and the resolved address, which is the point"
    );
    assert_eq!(
        by_range.check_ip(ip("93.184.216.35")),
        Ok(()),
        "/32 is one address and not its neighbours"
    );
}

#[test]
fn an_allowlisted_range_does_not_unblock_a_blocked_one() {
    // The same invariant as `an_allowlisted_host_in_a_blocked_range_is_still_refused`,
    // and asserted separately because a range is where somebody would reach for
    // the exception: "allow our 10.0.0.0/8" is exactly how a guard becomes a
    // suggestion.
    let policy = EgressPolicy::https_only()
        .allow_cidr(cidr("10.0.0.0/8"))
        .allow_cidr(cidr("169.254.0.0/16"));
    assert_eq!(
        policy.check_url("https://10.0.0.5/x"),
        Err(EgressError::Blocked)
    );
    assert_eq!(
        policy.check_ip(ip("169.254.169.254")),
        Err(EgressError::Blocked),
        "the metadata address, allowlisted, is still refused"
    );
}

#[test]
fn an_allowlist_of_hosts_alone_says_nothing_at_the_address_door() {
    // The test that keeps every name-shaped allowlist working once `check_ip`
    // started reading the lists. `resolve::check_url_resolved` satisfies the
    // allowlist at the host and then brings each resolved address through
    // `check_ip`; if a host allowlist refused there, a policy narrowed to
    // `.example.com` would refuse every address behind `hooks.example.com` —
    // which is the allowlist being satisfied twice instead of once.
    let policy = EgressPolicy::https_only().allow_host(".example.com");
    assert_eq!(
        policy.check_url("https://hooks.example.com/x"),
        Ok(()),
        "the host satisfies it"
    );
    assert_eq!(
        policy.check_ip(ip("93.184.216.34")),
        Ok(()),
        "and a public address is not refused for failing to be a hostname"
    );
    assert_eq!(
        policy.check_ip(ip("10.0.0.5")),
        Err(EgressError::Blocked),
        "the fixed ranges still apply at that door"
    );
}

#[test]
fn an_allowlist_of_ranges_alone_says_nothing_about_a_name() {
    // The mirror of the test above, and the limit `check_url` already
    // documents: it resolves nothing, so it has no address to hold against a
    // range. The range allowlist bites where an address exists.
    let policy = EgressPolicy::https_only().allow_cidr(cidr("93.184.216.0/24"));
    assert_eq!(
        policy.check_url("https://example.com/x"),
        Ok(()),
        "a name is not refused by a list that is only about addresses"
    );
    assert_eq!(
        policy.check_ip(ip("93.184.216.34")),
        Ok(()),
        "an address inside is allowed"
    );
    assert_eq!(
        policy.check_ip(ip("151.101.1.1")),
        Err(EgressError::NotAllowed),
        "and one outside is not"
    );
    assert_eq!(
        policy.check_url("https://151.101.1.1/x"),
        Err(EgressError::NotAllowed),
        "including when it is written as the host"
    );
}

#[test]
fn where_an_allowlist_carries_both_kinds_both_are_asked() {
    // The reading of "satisfied once" that this crate takes: once per door that
    // can judge the destination. An operator who named a host set *and* an
    // address set named both, and an allowlist of ranges that any allowlisted
    // name could walk around is a guard with a hole.
    let policy = EgressPolicy::https_only()
        .allow_host(".example.com")
        .allow_cidr(cidr("93.184.216.0/24"));
    assert_eq!(
        policy.check_url("https://hooks.example.com/x"),
        Ok(()),
        "the name alone passes the host door, which resolves nothing"
    );
    assert_eq!(
        policy.check_ip(ip("93.184.216.34")),
        Ok(()),
        "an address inside the range passes the address door"
    );
    assert_eq!(
        policy.check_ip(ip("151.101.1.1")),
        Err(EgressError::NotAllowed),
        "an address outside it does not, allowlisted name or no allowlisted name"
    );
    assert_eq!(
        policy.check_url("https://93.184.216.34/x"),
        Err(EgressError::NotAllowed),
        "and a literal in the range is still not a host under .example.com"
    );
}

#[test]
fn the_denylist_is_read_before_the_allowlist_for_ranges_too() {
    // "Everything in 93.184.216.0/24 except 93.184.216.34" is two calls that say
    // what they mean, exactly as it is for hosts.
    let policy = EgressPolicy::https_only()
        .deny_cidr(cidr("93.184.216.34"))
        .deny_cidr(cidr("151.101.0.0/16"))
        .allow_cidr(cidr("93.184.216.0/24"));
    assert_eq!(
        policy.check_ip(ip("93.184.216.34")),
        Err(EgressError::Denied),
        "the denied one address wins over the allowed range around it"
    );
    assert_eq!(policy.check_ip(ip("93.184.216.35")), Ok(()));

    // The assertion above does NOT prove the order, and the probe that swapped
    // the two lists killed nothing until this one was here: 93.184.216.34 is
    // *inside* the allowed range, so allowlist-first also reaches the denylist
    // and also answers `Denied`. The order is observable only where both lists
    // refuse — denied, and outside the allowlist — and then it decides which
    // refusal the operator reads. "You denied this" points at the line they
    // wrote; "it is not on the list" sends them hunting for an entry that is
    // not the reason. Same shape as `an_allowlist_narrows_and_a_denylist_wins`,
    // which has carried the equivalent case for hosts all along.
    assert_eq!(
        policy.check_ip(ip("151.101.1.1")),
        Err(EgressError::Denied),
        "denied beats un-allowlisted: the refusal names the rule that fired"
    );
}

#[test]
fn a_range_reaches_every_spelling_of_an_address() {
    // The same parser argument as the rest of this file: a range that only
    // matched the dotted-quad spelling would be walked around by
    // `https://1572395013/`, which is 93.184.216.5 written as an integer. The
    // guard reads the host with the WHATWG parser and then holds the *address*
    // against the range, so every spelling is one answer.
    let policy = EgressPolicy::https_only().deny_cidr(cidr("93.184.216.0/24"));
    for spelling in [
        "https://93.184.216.5/x",
        "https://1572395013/x",
        "https://0135.184.216.5/x",
        "https://0x5d.184.216.5/x",
        "https://[::ffff:93.184.216.5]/x",
    ] {
        assert_eq!(
            policy.check_url(spelling),
            Err(EgressError::Denied),
            "{spelling}"
        );
    }
}

#[test]
fn the_documentation_ranges_are_blocked_so_a_test_cannot_use_them_as_public() {
    // Written because it caught the first draft of the tests above: RFC 5737's
    // 192.0.2.0/24, 198.51.100.0/24 and 203.0.113.0/24 are the addresses
    // documentation is supposed to use, `Ipv4Addr::is_documentation` covers all
    // three, and this guard refuses them. So a test that reaches for
    // `203.0.113.5` as "a public address" is not testing what it says: it gets
    // `Blocked` before any list is consulted, and a test written the other way
    // round — asserting a refusal — would pass for the wrong reason forever.
    let policy = EgressPolicy::https_only();
    for documentation in ["192.0.2.1", "198.51.100.1", "203.0.113.5"] {
        assert_eq!(
            policy.check_ip(ip(documentation)),
            Err(EgressError::Blocked),
            "{documentation}"
        );
    }
    // And the addresses these tests do use are genuinely not refused, which is
    // the half that makes the assertions above mean something.
    for public in ["93.184.216.34", "151.101.1.1"] {
        assert_eq!(policy.check_ip(ip(public)), Ok(()), "{public}");
    }
}

// --- the one supported way to weaken the guard ------------------------------

#[test]
fn a_permitted_range_reaches_an_address_the_block_would_refuse() {
    // The reason this exists: a deployment whose endpoints live on its own
    // private network is not attacking itself.
    let policy =
        EgressPolicy::https_only().permit_blocked_cidr("10.0.0.0/8".parse().expect("a range"));
    assert_eq!(policy.check_url("https://10.0.0.5/ingest"), Ok(()));
    assert_eq!(
        policy.check_ip("10.0.0.5".parse().expect("an address")),
        Ok(())
    );
}

#[test]
fn a_permit_reaches_no_further_than_it_says() {
    let policy =
        EgressPolicy::https_only().permit_blocked_cidr("127.0.0.1/32".parse().expect("a range"));
    assert_eq!(policy.check_url("https://127.0.0.1/"), Ok(()));
    // One address, not the /8 around it, and nothing in another blocked range.
    assert_eq!(
        policy.check_url("https://127.0.0.2/"),
        Err(EgressError::Blocked)
    );
    assert_eq!(
        policy.check_url("https://169.254.169.254/latest/meta-data/"),
        Err(EgressError::Blocked)
    );
}

#[test]
fn a_denylist_still_beats_a_permit() {
    // Permit the network, refuse one host in it. The order is the point: the
    // denylist is read before the permit is even looked at.
    let policy = EgressPolicy::https_only()
        .permit_blocked_cidr("10.0.0.0/8".parse().expect("a range"))
        .deny_cidr("10.0.0.5/32".parse().expect("a range"));
    assert_eq!(policy.check_url("https://10.0.0.6/"), Ok(()));
    assert_eq!(
        policy.check_url("https://10.0.0.5/"),
        Err(EgressError::Denied)
    );
    assert_eq!(
        policy.check_ip("10.0.0.5".parse().expect("an address")),
        Err(EgressError::Denied)
    );
}

#[test]
fn a_permit_does_not_widen_an_allowlist() {
    // A policy that narrows still narrows. Permitting a range says "this is not
    // forbidden", never "this is allowed".
    let policy = EgressPolicy::https_only()
        .permit_blocked_cidr("10.0.0.0/8".parse().expect("a range"))
        .allow_cidr("10.1.0.0/16".parse().expect("a range"));
    assert_eq!(
        policy.check_ip("10.1.2.3".parse().expect("an address")),
        Ok(())
    );
    assert_eq!(
        policy.check_ip("10.9.9.9".parse().expect("an address")),
        Err(EgressError::NotAllowed),
        "permitted, and still not on the allowlist"
    );
}

#[test]
fn permitting_loopback_does_not_permit_the_name_localhost() {
    // The name is refused before any address exists, and stays refused however
    // much of 127.0.0.0/8 is permitted. A caller that means a local service
    // names it and resolves it.
    let policy =
        EgressPolicy::https_only().permit_blocked_cidr("127.0.0.0/8".parse().expect("a range"));
    assert_eq!(
        policy.check_url("https://localhost:8443/"),
        Err(EgressError::Blocked)
    );
    assert_eq!(
        policy.check_url("https://api.localhost/"),
        Err(EgressError::Blocked)
    );
    assert_eq!(policy.check_host("localhost"), Err(EgressError::Blocked));
    // The address it would have resolved to, however, is now reachable.
    assert_eq!(policy.check_url("https://127.0.0.1:8443/"), Ok(()));
}

#[test]
fn a_policy_that_permits_nothing_is_the_default() {
    // The whole value of the guard is that you have to ask. Nothing in
    // `https_only` permits anything.
    let bare = EgressPolicy::https_only();
    assert_eq!(
        bare.check_url("https://10.0.0.5/"),
        Err(EgressError::Blocked)
    );
    assert_eq!(
        bare.check_url("https://169.254.169.254/"),
        Err(EgressError::Blocked)
    );

    // And narrowing it does not permit anything either — it refuses EARLIER,
    // at the host door, because a literal that is not on the allowlist never
    // reaches the question of whether its range is blocked. Written out because
    // the first draft of this test expected `Blocked` and got `NotAllowed`: two
    // refusals, two different reasons, and only one of them is about ranges.
    let narrowed = EgressPolicy::https_only().allow_host("internal.example.com");
    assert_eq!(
        narrowed.check_url("https://10.0.0.5/"),
        Err(EgressError::NotAllowed)
    );
    assert_eq!(
        narrowed.check_ip("10.0.0.5".parse().expect("an address")),
        Err(EgressError::Blocked),
        "the address door has no host rule to narrow it, so the range decides"
    );
}

/// An IPv6 address that carries an IPv4 one reaches the IPv4 one: through a NAT64
/// gateway (`64:ff9b::/96`) or a 6to4 relay (`2002::/16`). The address inside is
/// the one that is judged.
#[test]
fn an_ipv4_address_inside_an_ipv6_one_is_judged_as_ipv4() {
    let policy = EgressPolicy::https_only();
    for inside in [
        "64:ff9b::a9fe:a9fe", // 169.254.169.254, the metadata service
        "64:ff9b::a00:1",     // 10.0.0.1
        "64:ff9b::7f00:1",    // 127.0.0.1
        "2002:a9fe:a9fe::1",
        "2002:a00:1::",
    ] {
        assert_eq!(policy.check_ip(ip(inside)), Err(EgressError::Blocked));
        assert_eq!(
            policy.check_url(&format!("https://[{inside}]/")),
            Err(EgressError::Blocked),
            "{inside}"
        );
    }
    // 8.8.8.8 through NAT64 is how an IPv6-only network reaches a public IPv4 host.
    assert_eq!(policy.check_ip(ip("64:ff9b::808:808")), Ok(()));

    // The lists read the address inside too.
    let denied = EgressPolicy::https_only().deny_cidr(cidr("8.8.8.0/24"));
    assert_eq!(
        denied.check_ip(ip("64:ff9b::808:808")),
        Err(EgressError::Denied)
    );
    let narrow = EgressPolicy::https_only().allow_cidr(cidr("8.8.8.0/24"));
    assert_eq!(narrow.check_ip(ip("64:ff9b::808:808")), Ok(()));
    let permit = EgressPolicy::https_only().permit_blocked_cidr(cidr("10.0.0.0/8"));
    assert_eq!(permit.check_ip(ip("64:ff9b::a00:1")), Ok(()));
    assert_eq!(
        permit.check_ip(ip("64:ff9b::a9fe:a9fe")),
        Err(EgressError::Blocked)
    );
}

/// The special-purpose ranges no outbound call has a reason to reach.
#[test]
fn the_special_purpose_ranges_are_blocked() {
    let policy = EgressPolicy::https_only();
    for blocked in [
        "0.1.2.3",          // 0.0.0.0/8, "this network"
        "192.0.0.192",      // 192.0.0.0/24, protocol assignments
        "198.18.0.1",       // 198.18.0.0/15, benchmarking
        "198.19.255.255",   // the end of it
        "224.0.0.1",        // multicast
        "240.0.0.1",        // reserved
        "::7f00:1",         // ::/96, IPv4-compatible (deprecated)
        "64:ff9b:1::a00:1", // 64:ff9b:1::/48, local-use NAT64
        "100::1",           // discard-only
        "2001::1",          // Teredo
        "2001:db8::1",      // documentation
        "fec0::1",          // site-local (deprecated)
        "ff02::1",          // multicast
    ] {
        assert_eq!(
            policy.check_ip(ip(blocked)),
            Err(EgressError::Blocked),
            "{blocked}"
        );
    }
    // The neighbours of those ranges stay reachable.
    for public in [
        "1.0.0.1",
        "192.0.1.1",
        "198.17.255.255",
        "198.20.0.1",
        "223.255.255.254",
        "2001:4860:4860::8888",
        "2606:4700:4700::1111",
    ] {
        assert_eq!(policy.check_ip(ip(public)), Ok(()), "{public}");
    }
}
