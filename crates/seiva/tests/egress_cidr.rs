//! The range type on its own (ADR 0045, F1b).
//!
//! ADR 0045 says, in its own words, that "a CIDR parser with no test behind it
//! is how a guard gets a hole". These are that test: the parser's refusals, the
//! two ends of the prefix, the byte that is only partly compared, and the
//! IPv4-mapped spelling that would otherwise be a bypass in one direction and a
//! rule matching nothing in the other.

#![cfg(feature = "egress")]

use std::net::IpAddr;

use seiva::egress::{Cidr, CidrError};

fn cidr(text: &str) -> Cidr {
    text.parse().expect("a range a test wrote")
}

fn ip(text: &str) -> IpAddr {
    text.parse().expect("an address a test wrote")
}

#[test]
fn a_range_contains_its_own_network_and_its_last_address() {
    let range = cidr("10.0.0.0/8");
    assert!(range.contains(ip("10.0.0.0")), "the network itself");
    assert!(range.contains(ip("10.255.255.255")), "the last address");
    assert!(range.contains(ip("10.1.2.3")), "one in the middle");
    assert!(!range.contains(ip("11.0.0.0")), "one past the end");
    assert!(!range.contains(ip("9.255.255.255")), "one before the start");
}

#[test]
fn a_bare_address_is_that_address_and_nothing_else() {
    // The entry `deny_host` cannot write: one *resolved* address.
    let one = cidr("203.0.113.5");
    assert_eq!(one.prefix(), 32, "a bare v4 address is a /32");
    assert!(one.contains(ip("203.0.113.5")));
    assert!(!one.contains(ip("203.0.113.4")));
    assert!(!one.contains(ip("203.0.113.6")));

    let six = cidr("2001:db8::1");
    assert_eq!(six.prefix(), 128, "a bare v6 address is a /128");
    assert!(six.contains(ip("2001:db8::1")));
    assert!(!six.contains(ip("2001:db8::2")));
}

#[test]
fn a_prefix_of_zero_is_the_whole_family_and_only_that_family() {
    // The loop's bottom end: `whole` is 0 and `bits` is 0, so nothing is
    // compared. Written out because the shift that would clear 32 bits is a
    // panic in debug Rust, and this is the test that would catch it.
    let all4 = cidr("0.0.0.0/0");
    assert!(all4.contains(ip("1.2.3.4")));
    assert!(all4.contains(ip("255.255.255.255")));
    assert!(
        !all4.contains(ip("2001:db8::1")),
        "an IPv4 range holds no IPv6 address"
    );

    let all6 = cidr("::/0");
    assert!(all6.contains(ip("2001:db8::1")));
    assert!(
        !all6.contains(ip("1.2.3.4")),
        "an IPv6 range holds no IPv4 address"
    );
}

#[test]
fn a_full_length_prefix_is_the_loops_other_end() {
    // `whole` is the whole address and `bits` is 0: the slice comparison runs
    // to the end and the masked byte is never indexed. An off-by-one here is a
    // panic, not a wrong answer, which is why both ends get a test.
    assert!(cidr("10.0.0.1/32").contains(ip("10.0.0.1")));
    assert!(!cidr("10.0.0.1/32").contains(ip("10.0.0.0")));
    assert!(cidr("::1/128").contains(ip("::1")));
    assert!(!cidr("::1/128").contains(ip("::2")));
}

#[test]
fn a_prefix_that_splits_a_byte_compares_only_that_bytes_top_bits() {
    // /28 keeps the top four bits of the fourth byte: 10.0.0.16 through
    // 10.0.0.31, and nothing either side. This is the arm a byte-wise
    // comparison gets wrong by comparing the whole byte or none of it.
    let range = cidr("10.0.0.16/28");
    assert!(range.contains(ip("10.0.0.16")), "first in the range");
    assert!(range.contains(ip("10.0.0.31")), "last in the range");
    assert!(!range.contains(ip("10.0.0.15")), "one below");
    assert!(!range.contains(ip("10.0.0.32")), "one above");

    // /31 is the narrowest range that is not one address: two of them.
    let pair = cidr("10.0.0.2/31");
    assert!(pair.contains(ip("10.0.0.2")));
    assert!(pair.contains(ip("10.0.0.3")));
    assert!(!pair.contains(ip("10.0.0.1")));
    assert!(!pair.contains(ip("10.0.0.4")));

    // The same for IPv6, where the partly-compared byte is in a segment.
    let six = cidr("2001:db8::/127");
    assert!(six.contains(ip("2001:db8::")));
    assert!(six.contains(ip("2001:db8::1")));
    assert!(!six.contains(ip("2001:db8::2")));
}

#[test]
fn a_mapped_address_cannot_walk_around_an_ipv4_range() {
    // `::ffff:10.0.0.5` reaches 10.0.0.5. A range that did not unwrap it would
    // be bypassed by one spelling, which is the same bug the fixed blocked
    // ranges already unwrap for.
    let private = cidr("10.0.0.0/8");
    assert!(private.contains(ip("::ffff:10.0.0.5")));
    assert!(private.contains(ip("::ffff:10.255.255.255")));
    assert!(!private.contains(ip("::ffff:11.0.0.1")));
    // And the same written the other way round, which is the form a resolver
    // is more likely to hand over.
    assert!(private.contains(ip("::ffff:10.1.2.3")));
}

#[test]
fn an_ipv6_range_does_not_contain_the_ipv4_it_looks_like() {
    // The reverse of the unwrapping: once an address is read as IPv4 there is
    // nothing for a real IPv6 range to compare it against, and a comparison
    // across families has no meaning. Written down because the tempting
    // implementation — compare the 16 bytes — would say yes here.
    let six = cidr("2001:db8::/32");
    assert!(!six.contains(ip("1.2.3.4")));
    assert!(!six.contains(ip("10.0.0.1")));
}

#[test]
fn an_address_with_bits_below_the_prefix_is_an_error_and_not_a_wider_range() {
    // On a denylist masking is the safe direction; on an allowlist it widens
    // the entry past what was written. One rule for both, and it is the strict
    // one — see the module documentation.
    let error = "203.0.113.5/24"
        .parse::<Cidr>()
        .expect_err("host bits are set");
    assert!(
        matches!(error, CidrError::HostBitsSet { .. }),
        "got {error:?}"
    );
    // The message has to say what to write instead, or the error is a riddle.
    let text = error.to_string();
    assert!(text.contains("203.0.113.0/24"), "the range: {text}");
    assert!(text.contains("203.0.113.5/32"), "the one address: {text}");

    // The same for IPv6, and for the /0 nobody writes by accident twice.
    assert!(matches!(
        "2001:db8::1/32".parse::<Cidr>(),
        Err(CidrError::HostBitsSet { .. })
    ));
    assert!(matches!(
        "1.2.3.4/0".parse::<Cidr>(),
        Err(CidrError::HostBitsSet { .. })
    ));
}

#[test]
fn a_prefix_longer_than_the_family_is_an_error() {
    let v4 = "10.0.0.0/33".parse::<Cidr>().expect_err("33 > 32");
    assert!(
        matches!(
            v4,
            CidrError::PrefixTooLong {
                prefix: 33,
                bits: 32
            }
        ),
        "got {v4:?}"
    );
    let v6 = "2001:db8::/129".parse::<Cidr>().expect_err("129 > 128");
    assert!(
        matches!(
            v6,
            CidrError::PrefixTooLong {
                prefix: 129,
                bits: 128
            }
        ),
        "got {v6:?}"
    );
    // 32 on IPv4 is fine and 128 on IPv6 is fine: the boundary is not off by
    // one, which this asserts rather than assumes.
    assert!("10.0.0.1/32".parse::<Cidr>().is_ok());
    assert!("2001:db8::1/128".parse::<Cidr>().is_ok());
}

#[test]
fn a_prefix_that_is_not_plain_digits_is_an_error() {
    // `u8::from_str` accepts "+8", and a guard that reads a configuration value
    // more generously than the person who wrote it is a guard with a surprise
    // in it.
    for written in ["+8", " 8", "8 ", "0x8", "8a", "", "٨"] {
        let text = format!("10.0.0.0/{written}");
        let error = text.parse::<Cidr>().unwrap_err_or_else_description(&text);
        assert!(
            matches!(error, CidrError::Prefix(_)),
            "{text}: got {error:?}"
        );
    }
    // A prefix that is digits but does not fit in a u8 is still a prefix error
    // and not a panic.
    assert!(matches!(
        "10.0.0.0/999".parse::<Cidr>(),
        Err(CidrError::Prefix(_))
    ));
}

#[test]
fn a_network_that_is_not_an_address_is_an_error_naming_it() {
    // The common cause is a hostname in a range list, so the error carries it.
    let error = "example.com/24"
        .parse::<Cidr>()
        .expect_err("not an address");
    assert!(matches!(error, CidrError::Address(_)), "got {error:?}");
    assert!(
        error.to_string().contains("example.com"),
        "the error names what was written: {error}"
    );
    assert!(matches!("".parse::<Cidr>(), Err(CidrError::Address(_))));
    assert!(matches!("/24".parse::<Cidr>(), Err(CidrError::Address(_))));
}

#[test]
fn whitespace_is_not_trimmed() {
    // Deliberate: trimming turns a typo into a rule nobody meant to write, and
    // the caller parsing a configuration file can trim it where it can also log
    // which line it came from.
    assert!(" 10.0.0.0/8".parse::<Cidr>().is_err());
    assert!("10.0.0.0/8 ".parse::<Cidr>().is_err());
    assert!("10.0.0.0 /8".parse::<Cidr>().is_err());
}

#[test]
fn more_than_one_slash_is_an_error() {
    let error = "10.0.0.0/8/8".parse::<Cidr>().expect_err("two prefixes");
    assert!(matches!(error, CidrError::Shape(_)), "got {error:?}");
}

#[test]
fn an_ipv4_mapped_network_is_refused_rather_than_matching_nothing() {
    // It parses as an address, and every address under test is unwrapped before
    // it is compared, so this rule could never match. A rule that can never
    // match is, on a denylist, a hole that reads like a guard.
    let error = "::ffff:10.0.0.0/104"
        .parse::<Cidr>()
        .expect_err("mapped network");
    assert!(
        matches!(error, CidrError::Ipv4Mapped { .. }),
        "got {error:?}"
    );
    assert!(
        error.to_string().contains("10.0.0.0/8"),
        "it names the IPv4 spelling to write instead: {error}"
    );

    // A prefix shorter than the mapped block has no IPv4 spelling at all, and
    // is refused all the same rather than silently kept.
    let short = "::ffff:0:0/64".parse::<Cidr>().expect_err("mapped network");
    assert!(
        matches!(short, CidrError::Ipv4Mapped { .. }),
        "got {short:?}"
    );
}

#[test]
fn a_range_prints_as_it_parses() {
    // Round-trip, so an operator reading a range back out of a policy sees the
    // thing they could paste in again. A bare address prints with the prefix it
    // was read as, which is the honest spelling of what it matches.
    for text in ["10.0.0.0/8", "0.0.0.0/0", "::/0", "2001:db8::/32"] {
        assert_eq!(cidr(text).to_string(), text);
    }
    assert_eq!(cidr("203.0.113.5").to_string(), "203.0.113.5/32");
    assert_eq!(cidr("::1").to_string(), "::1/128");
    // And the printed form parses back to the same range.
    for text in ["10.0.0.0/8", "203.0.113.5", "::1", "2001:db8::/127"] {
        let once = cidr(text);
        assert_eq!(cidr(&once.to_string()), once, "{text}");
    }
}

#[test]
fn the_network_and_prefix_are_readable() {
    let range = cidr("10.0.0.0/8");
    assert_eq!(range.network(), ip("10.0.0.0"));
    assert_eq!(range.prefix(), 8);
}

/// A tiny helper so the loop above reports which input failed to fail.
trait UnwrapErrOrElseDescription {
    type Error;
    fn unwrap_err_or_else_description(self, what: &str) -> Self::Error;
}

impl<T: std::fmt::Debug, E> UnwrapErrOrElseDescription for Result<T, E> {
    type Error = E;
    fn unwrap_err_or_else_description(self, what: &str) -> E {
        match self {
            Ok(value) => panic!("{what} parsed instead of failing: {value:?}"),
            Err(error) => error,
        }
    }
}
