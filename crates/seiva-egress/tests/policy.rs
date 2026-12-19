//! What the shared egress guard refuses, and what it deliberately does not see.
//!
//! The spelling tests are the point of the whole crate. A guard that reads a host
//! differently from the client that dials it is not a guard but a second opinion:
//! `https://2130706433/`, `https://0x7f.0.0.1/`, `https://127.1/` and
//! `https://127.0.0.1\@example.com/` all reach 127.0.0.1, and only the WHATWG
//! parser — the one `reqwest` uses — agrees with the client about that.

use std::net::IpAddr;

use seiva_egress::{EgressError, EgressPolicy};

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
