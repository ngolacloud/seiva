//! Resolve-and-pin: what the guard refuses once it can see a name's addresses.
//!
//! [`seiva_egress::EgressPolicy::check_url`] reads the host as written, and for
//! a name that is half an answer: `internal.example.com` is not `localhost`, is
//! on no deny list, and resolves to `127.0.0.1`. These tests are about the other
//! half.
//!
//! The whole file is behind the `testing` feature, which turns on `resolve`: the
//! default build of this crate has no resolver to test. The CI job runs it with
//! `--all-features`, because `cargo test --workspace` alone compiles this and
//! never runs it — a green suite that silently runs fewer tests is the failure
//! mode this comment exists to prevent.
#![cfg(feature = "testing")]

use std::net::IpAddr;

use seiva_egress::resolve::StaticResolver;
use seiva_egress::{check_url_resolved, EgressError, EgressPolicy, HostResolver, ResolveError};

fn policy() -> EgressPolicy {
    EgressPolicy::https_only()
}

fn address(text: &str) -> IpAddr {
    text.parse().expect("a literal address in a test")
}

#[tokio::test]
async fn a_name_that_resolves_into_a_blocked_range_is_refused() {
    // The gap this module exists to close: the name is not `localhost`, is on no
    // deny list, and `check_url` passes it.
    let resolver = StaticResolver::new().with("internal.example.com", &["127.0.0.1"]);
    let url = "https://internal.example.com/hook";

    policy()
        .check_url(url)
        .expect("the written host alone says nothing");

    let error = check_url_resolved(&policy(), url, &resolver)
        .await
        .expect_err("the resolved address is loopback");
    assert!(matches!(error, EgressError::Blocked), "got {error:?}");
}

#[tokio::test]
async fn a_name_that_resolves_to_a_public_address_is_approved_and_pinned() {
    // The control. Without it, the refusal above would prove only that the
    // function refuses everything.
    let resolver = StaticResolver::new().with("example.com", &["93.184.216.34"]);

    let pinned = check_url_resolved(&policy(), "https://example.com/hook", &resolver)
        .await
        .expect("a public address is allowed");

    assert_eq!(pinned, vec![address("93.184.216.34")]);
    assert_eq!(
        resolver.asked(),
        vec!["example.com".to_owned()],
        "the name is resolved once; the caller dials what came back"
    );
}

#[tokio::test]
async fn every_address_of_a_good_answer_comes_back() {
    // A caller that got one address of four would retry the other three by
    // resolving the name again, which is the window this function closes.
    let resolver = StaticResolver::new().with(
        "example.com",
        &["93.184.216.34", "93.184.216.35", "2606:2800:220:1::1"],
    );

    let pinned = check_url_resolved(&policy(), "https://example.com/", &resolver)
        .await
        .expect("all three are public");

    assert_eq!(
        pinned,
        vec![
            address("93.184.216.34"),
            address("93.184.216.35"),
            address("2606:2800:220:1::1"),
        ]
    );
}

#[tokio::test]
async fn one_bad_address_among_good_ones_refuses_the_whole_name() {
    // DNS rebinding in one line: the answer carries a reachable address and a
    // loopback one. Using the reachable half would hand the attacker a retry and
    // the caller a connection to a partly-inside host.
    let resolver =
        StaticResolver::new().with("rebind.example.com", &["93.184.216.34", "127.0.0.1"]);

    let error = check_url_resolved(&policy(), "https://rebind.example.com/", &resolver)
        .await
        .expect_err("one loopback address refuses the name");
    assert!(matches!(error, EgressError::Blocked), "got {error:?}");
}

#[tokio::test]
async fn the_order_of_the_answer_does_not_change_the_verdict() {
    // The same pair the other way round. A loop that stopped at the first
    // address that passed would approve this one and refuse the last.
    let resolver =
        StaticResolver::new().with("rebind.example.com", &["127.0.0.1", "93.184.216.34"]);

    let error = check_url_resolved(&policy(), "https://rebind.example.com/", &resolver)
        .await
        .expect_err("a loopback address first is still a refusal");
    assert!(matches!(error, EgressError::Blocked), "got {error:?}");
}

#[tokio::test]
async fn an_ip_literal_asks_the_resolver_nothing() {
    let resolver = StaticResolver::new();

    let pinned = check_url_resolved(&policy(), "https://93.184.216.34/", &resolver)
        .await
        .expect("a public literal is allowed");

    assert_eq!(pinned, vec![address("93.184.216.34")]);
    assert!(
        resolver.asked().is_empty(),
        "a literal was already checked against the ranges; DNS has nothing to add"
    );
}

#[tokio::test]
async fn a_public_ipv6_literal_asks_the_resolver_nothing_either() {
    // The v6 arm of the same branch. Without this, a `Host::Ipv6` arm that
    // fell through to the resolver would still pass every other test here.
    let resolver = StaticResolver::new();

    let pinned = check_url_resolved(&policy(), "https://[2606:2800:220:1::1]/", &resolver)
        .await
        .expect("a public v6 literal is allowed");

    assert_eq!(pinned, vec![address("2606:2800:220:1::1")]);
    assert!(resolver.asked().is_empty());
}

#[tokio::test]
async fn a_blocked_literal_is_refused_before_the_resolver_is_asked() {
    let resolver = StaticResolver::new();

    let error = check_url_resolved(&policy(), "https://127.0.0.1/", &resolver)
        .await
        .expect_err("loopback");
    assert!(matches!(error, EgressError::Blocked), "got {error:?}");
    assert!(resolver.asked().is_empty());
}

#[tokio::test]
async fn an_ipv6_literal_mapping_onto_loopback_is_refused_without_a_lookup() {
    let resolver = StaticResolver::new();

    let error = check_url_resolved(&policy(), "https://[::ffff:127.0.0.1]/", &resolver)
        .await
        .expect_err("an IPv4-mapped loopback is loopback");
    assert!(matches!(error, EgressError::Blocked), "got {error:?}");
    assert!(resolver.asked().is_empty());
}

#[tokio::test]
async fn the_policy_runs_before_the_resolver() {
    // A refused scheme, a denied host and a host outside an allowlist must all
    // cost zero lookups: the cheap check is also the one that does not leak the
    // host to a resolver.
    let resolver = StaticResolver::new().with("example.com", &["93.184.216.34"]);

    let plain = check_url_resolved(&policy(), "http://example.com/", &resolver)
        .await
        .expect_err("http is not https");
    assert!(matches!(plain, EgressError::Scheme(..)), "got {plain:?}");

    let denied = policy().deny_host("example.com");
    let refused = check_url_resolved(&denied, "https://example.com/", &resolver)
        .await
        .expect_err("denied");
    assert!(matches!(refused, EgressError::Denied), "got {refused:?}");

    let narrow = policy().allow_host("elsewhere.test");
    let outside = check_url_resolved(&narrow, "https://example.com/", &resolver)
        .await
        .expect_err("not on the allowlist");
    assert!(
        matches!(outside, EgressError::NotAllowed),
        "got {outside:?}"
    );

    assert!(
        resolver.asked().is_empty(),
        "nothing reached the resolver: {:?}",
        resolver.asked()
    );
}

#[tokio::test]
async fn a_name_with_no_addresses_is_no_host_and_not_blocked() {
    let resolver = StaticResolver::new().with("empty.example.com", &[]);

    let error = check_url_resolved(&policy(), "https://empty.example.com/", &resolver)
        .await
        .expect_err("nothing to allow");
    assert!(
        matches!(error, EgressError::NoHost),
        "an empty answer is not the same as a refused address: {error:?}"
    );
}

#[tokio::test]
async fn a_lookup_that_did_not_answer_is_its_own_error() {
    let resolver = StaticResolver::new().unavailable("flaky.example.com");

    let error = check_url_resolved(&policy(), "https://flaky.example.com/", &resolver)
        .await
        .expect_err("the resolver was unreachable");
    assert!(
        matches!(error, EgressError::Unresolvable(_)),
        "a caller deciding whether to retry needs this apart from Blocked: {error:?}"
    );
}

#[tokio::test]
async fn a_name_that_does_not_exist_is_also_unresolvable_and_not_allowed() {
    // The table knows no names, so this is NXDOMAIN. A guard that let an
    // unresolvable name through on the grounds that it found no bad address
    // would be the fail-open this crate's first paragraph refuses.
    let resolver = StaticResolver::new();

    let error = check_url_resolved(&policy(), "https://nowhere.example.com/", &resolver)
        .await
        .expect_err("no such name");
    assert!(
        matches!(error, EgressError::Unresolvable(_)),
        "got {error:?}"
    );
}

#[tokio::test]
async fn the_resolver_is_asked_for_the_host_as_the_parser_read_it() {
    // Not as the caller typed it. `https://EXAMPLE.COM/x` is the same name, and
    // a resolver asked the raw string would miss the row.
    let resolver = StaticResolver::new().with("example.com", &["93.184.216.34"]);

    check_url_resolved(&policy(), "https://EXAMPLE.COM/x", &resolver)
        .await
        .expect("the parser lowercases the host");

    assert_eq!(resolver.asked(), vec!["example.com".to_owned()]);
}

#[tokio::test]
async fn the_double_answers_not_found_for_a_name_it_was_never_given() {
    // The double's own default, stated as a test rather than as a doc comment: a
    // double that silently approves the unexpected hides the test you forgot to
    // write.
    let resolver = StaticResolver::new().with("example.com", &["93.184.216.34"]);

    let error = resolver
        .resolve("other.example.com")
        .await
        .expect_err("the table does not carry it");
    assert!(matches!(error, ResolveError::NotFound(_)), "got {error:?}");
}

#[tokio::test]
async fn the_double_matches_a_table_written_with_capitals_or_a_trailing_dot() {
    // The table is written by hand and the host arrives from the URL parser,
    // which lower-cases it and drops no dot. Without the double normalising its
    // own keys, `with("EXAMPLE.COM.")` would silently answer `NotFound` and the
    // test using it would prove the opposite of what it says.
    let resolver = StaticResolver::new().with("EXAMPLE.COM.", &["93.184.216.34"]);

    let pinned = check_url_resolved(&policy(), "https://example.com/", &resolver)
        .await
        .expect("the table carries this name, however it was spelled");
    assert_eq!(pinned, vec![address("93.184.216.34")]);
}

#[tokio::test]
async fn the_system_resolver_refuses_a_name_carrying_a_colon() {
    // `host:0` would be ambiguous. Not reachable through `check_url_resolved` —
    // the parser turns `[::1]` into `Host::Ipv6` — so this asks the resolver
    // directly.
    let error = seiva_egress::SystemResolver
        .resolve("not:a:name")
        .await
        .expect_err("a colon is not part of a host name");
    assert!(matches!(error, ResolveError::NotFound(_)), "got {error:?}");
}

#[tokio::test]
async fn the_system_resolver_answers_for_a_name_every_machine_has() {
    // `localhost` is in `/etc/hosts` on every machine this runs on, so this
    // needs no network and no DNS server. It proves the adapter is wired to the
    // system resolver at all — and the address it comes back with is exactly the
    // one the guard refuses, which is the point.
    let addresses = seiva_egress::SystemResolver
        .resolve("localhost")
        .await
        .expect("every machine resolves localhost");
    assert!(
        !addresses.is_empty(),
        "the system resolver answered with nothing for localhost"
    );
    assert!(
        addresses.iter().all(|a| policy().check_ip(*a).is_err()),
        "every address localhost resolves to is one the guard refuses: {addresses:?}"
    );
}
