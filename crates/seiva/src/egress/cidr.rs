//! An address range on an allowlist or a denylist (ADR 0045, F1b).
//!
//! The lists were host-shaped: `example.com`, `.example.com`, and an IP literal
//! matched as the string somebody wrote. That denies one address without
//! denying its range, and it cannot say `10.0.0.0/8` at all — which is the entry
//! ADR 0045's Decision names when it says "hosts/**ranges**".
//!
//! # Why this is a type and not a string the policy parses
//!
//! [`EgressPolicy::deny_cidr`](crate::egress::EgressPolicy::deny_cidr) takes a `Cidr`
//! rather than a `&str`, so there is no way to put an unparseable range into a
//! policy and no reason for the builder to be fallible. The one parser is
//! [`FromStr`](std::str::FromStr), it is tested on its own, and a malformed
//! entry is refused where the configuration string lives:
//!
//! ```
//! # use seiva::egress::{Cidr, EgressPolicy};
//! # fn main() -> Result<(), Box<dyn std::error::Error>> {
//! let policy = EgressPolicy::https_only().deny_cidr("203.0.113.0/24".parse::<Cidr>()?);
//! # let _ = policy;
//! # Ok(())
//! # }
//! ```
//!
//! The alternative shapes were a builder that panics — rude in a library, and a
//! process killed by a typo in a config file — and a `Result`-returning builder,
//! which breaks the chain and gives two ways to say one thing.
//!
//! # What the parser refuses, and why each refusal is worth an error
//!
//! - **Host bits set.** `203.0.113.5/24` is refused rather than quietly read as
//!   `203.0.113.0/24`. On a denylist, masking is the safe direction; on an
//!   **allowlist** it widens the entry past what was written, and a typo that
//!   widens an allowlist is the hole this whole crate exists to not have. One
//!   rule for both lists, and it is the strict one.
//! - **An IPv4-mapped IPv6 network.** `::ffff:10.0.0.0/104` parses as an address
//!   and would then match nothing, because an address under test is unwrapped to
//!   its IPv4 form before it is compared (so that `::ffff:10.0.0.5` cannot walk
//!   around a `10.0.0.0/8` entry). A rule that can never match is, on a
//!   denylist, a hole that reads like a guard. It is refused, naming the IPv4
//!   spelling to write instead.
//! - **A prefix longer than the family.** `/33` on IPv4, `/129` on IPv6.
//! - **Anything but ASCII digits in the prefix.** `u8::from_str` accepts `+8`,
//!   and a guard should not.
//!
//! Whitespace is **not** trimmed: ` 10.0.0.0/8` is an error. Trimming is the
//! kind of helpfulness that turns a typo into a rule nobody meant to write.
//!
//! A bare address is a host route: `10.0.0.5` is `10.0.0.5/32` and `::1` is
//! `::1/128`. That is what makes `deny_cidr` able to refuse exactly one resolved
//! address, which `deny_host` cannot do — it matches the host as written, and a
//! resolved address was never written anywhere.

use std::fmt;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};
use std::str::FromStr;

/// Why a range could not be read.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum CidrError {
    /// More than one `/`.
    #[error("a range is an address, optionally followed by one /prefix; got {0:?}")]
    Shape(String),
    /// The part before the `/` is not an IP address. Carries it, because the
    /// common cause is a hostname in an address list.
    #[error("{0:?} is not an IP address; a range's network is an address, not a name")]
    Address(String),
    /// The part after the `/` is not a plain decimal number.
    #[error("{0:?} is not a prefix length; write it in plain decimal digits")]
    Prefix(String),
    /// The prefix is longer than the address family has bits.
    #[error("a /{prefix} prefix is longer than the {bits} bits of this address family")]
    PrefixTooLong {
        /// What was written.
        prefix: u8,
        /// 32 for IPv4, 128 for IPv6.
        bits: u8,
    },
    /// The address has bits set below the prefix.
    #[error(
        "{written} has bits set below /{prefix}; write {network}/{prefix} if that is the range, \
         or {written}/{bits} if that is the one address"
    )]
    HostBitsSet {
        /// The address as written.
        written: String,
        /// What it would be with the host bits cleared.
        network: String,
        /// The prefix that was written.
        prefix: u8,
        /// The prefix that would make it one address.
        bits: u8,
    },
    /// An IPv4-mapped IPv6 network, which could never match anything.
    #[error(
        "{written} is an IPv4-mapped IPv6 network and would match nothing, because an address is \
         unwrapped to its IPv4 form before it is compared; write it as {suggestion}"
    )]
    Ipv4Mapped {
        /// The network as written.
        written: String,
        /// The equivalent IPv4 range, when the prefix allows one to be named.
        suggestion: String,
    },
}

/// An address range: a network address and a prefix length.
///
/// Built by parsing — see the [module documentation](self) for what the parser
/// refuses and why — and used by
/// [`EgressPolicy::allow_cidr`](crate::egress::EgressPolicy::allow_cidr) and
/// [`EgressPolicy::deny_cidr`](crate::egress::EgressPolicy::deny_cidr).
///
/// ```
/// # use seiva::egress::Cidr;
/// # fn main() -> Result<(), Box<dyn std::error::Error>> {
/// let range: Cidr = "10.0.0.0/8".parse()?;
/// assert!(range.contains("10.255.0.1".parse()?));
/// assert!(!range.contains("11.0.0.1".parse()?));
///
/// // An IPv4-mapped address is unwrapped before it is compared, so this cannot
/// // be used to walk around an IPv4 entry.
/// assert!(range.contains("::ffff:10.0.0.5".parse()?));
/// # Ok(())
/// # }
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Cidr {
    network: IpAddr,
    prefix: u8,
}

impl Cidr {
    /// Build a range from an address and a prefix length.
    ///
    /// # Errors
    ///
    /// [`CidrError::PrefixTooLong`] if the prefix exceeds the family's bits,
    /// [`CidrError::HostBitsSet`] if `network` has bits set below the prefix,
    /// and [`CidrError::Ipv4Mapped`] for an IPv4-mapped IPv6 network. See the
    /// [module documentation](self) for why each is an error rather than
    /// something to normalise.
    pub fn new(network: IpAddr, prefix: u8) -> Result<Self, CidrError> {
        let bits = family_bits(network);
        if prefix > bits {
            return Err(CidrError::PrefixTooLong { prefix, bits });
        }
        if let IpAddr::V6(v6) = network {
            if let Some(mapped) = v6.to_ipv4_mapped() {
                // Only a prefix inside the mapped block names an IPv4 range; a
                // shorter one spans more than the mapped block and has no IPv4
                // spelling at all, so say what we can and refuse either way.
                let suggestion = if prefix >= 96 {
                    format!("{mapped}/{}", prefix - 96)
                } else {
                    "an IPv4 range".to_owned()
                };
                return Err(CidrError::Ipv4Mapped {
                    written: format!("{network}/{prefix}"),
                    suggestion,
                });
            }
        }
        let masked = mask(network, prefix);
        if masked != network {
            return Err(CidrError::HostBitsSet {
                written: network.to_string(),
                network: masked.to_string(),
                prefix,
                bits,
            });
        }
        Ok(Self { network, prefix })
    }

    /// The network address, with every bit below the prefix clear.
    #[must_use]
    pub fn network(&self) -> IpAddr {
        self.network
    }

    /// The prefix length in bits.
    #[must_use]
    pub fn prefix(&self) -> u8 {
        self.prefix
    }

    /// Whether `ip` falls inside this range.
    ///
    /// An IPv4-mapped IPv6 address is unwrapped first, so `::ffff:10.0.0.5` is
    /// inside `10.0.0.0/8` — the same unwrapping the fixed blocked ranges do,
    /// and for the same reason: otherwise it is a one-spelling bypass. An IPv4
    /// range never contains a real IPv6 address, and the reverse, because they
    /// are different families and a comparison across them has no meaning.
    #[must_use]
    pub fn contains(&self, ip: IpAddr) -> bool {
        match (self.network, canonical(ip)) {
            (IpAddr::V4(net), IpAddr::V4(ip)) => {
                prefix_eq(&net.octets(), &ip.octets(), self.prefix)
            }
            (IpAddr::V6(net), IpAddr::V6(ip)) => {
                prefix_eq(&net.octets(), &ip.octets(), self.prefix)
            }
            _ => false,
        }
    }
}

impl fmt::Display for Cidr {
    /// Always with the prefix, so a bare address parsed as a host route prints
    /// as `10.0.0.5/32` and the output parses back to the same range.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}/{}", self.network, self.prefix)
    }
}

impl FromStr for Cidr {
    type Err = CidrError;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        let mut parts = text.splitn(3, '/');
        let address = parts.next().unwrap_or_default();
        let prefix = parts.next();
        if parts.next().is_some() {
            return Err(CidrError::Shape(text.to_owned()));
        }
        let network: IpAddr = address
            .parse()
            .map_err(|_| CidrError::Address(address.to_owned()))?;
        let prefix = match prefix {
            // A bare address is a host route: the whole address must match.
            None => family_bits(network),
            Some(written) => {
                // `u8::from_str` accepts `+8` and a guard should not, so the
                // digits are checked before they are read. `is_empty` first:
                // `"".chars().all(..)` is true, and `10.0.0.0/` is not a range.
                if written.is_empty() || !written.bytes().all(|b| b.is_ascii_digit()) {
                    return Err(CidrError::Prefix(written.to_owned()));
                }
                written
                    .parse()
                    .map_err(|_| CidrError::Prefix(written.to_owned()))?
            }
        };
        Self::new(network, prefix)
    }
}

/// 32 or 128.
fn family_bits(ip: IpAddr) -> u8 {
    match ip {
        IpAddr::V4(_) => 32,
        IpAddr::V6(_) => 128,
    }
}

/// An IPv4-mapped IPv6 address read as the IPv4 address it is.
fn canonical(ip: IpAddr) -> IpAddr {
    match ip {
        IpAddr::V6(v6) => match v6.to_ipv4_mapped() {
            Some(v4) => IpAddr::V4(v4),
            None => ip,
        },
        IpAddr::V4(_) => ip,
    }
}

/// `ip` with every bit below `prefix` cleared.
fn mask(ip: IpAddr, prefix: u8) -> IpAddr {
    match ip {
        IpAddr::V4(v4) => {
            let bits = u32::from(v4);
            // A shift by the full width is undefined in C and a panic in debug
            // Rust, so a /0 is spelled out rather than shifted.
            let keep = if prefix == 0 {
                0
            } else {
                u32::MAX << (32 - u32::from(prefix))
            };
            IpAddr::V4(Ipv4Addr::from(bits & keep))
        }
        IpAddr::V6(v6) => {
            let bits = u128::from(v6);
            let keep = if prefix == 0 {
                0
            } else {
                u128::MAX << (128 - u32::from(prefix))
            };
            IpAddr::V6(Ipv6Addr::from(bits & keep))
        }
    }
}

/// Whether two addresses agree on their first `prefix` bits.
///
/// Byte-wise rather than on the integer, because the whole-bytes half is a slice
/// comparison and the remainder is one masked byte — and because a `/0` and a
/// `/32` are then the two ends of the same loop instead of two special cases.
fn prefix_eq(network: &[u8], ip: &[u8], prefix: u8) -> bool {
    let whole = usize::from(prefix / 8);
    let bits = prefix % 8;
    if network[..whole] != ip[..whole] {
        return false;
    }
    if bits == 0 {
        return true;
    }
    // Reachable only when `bits != 0`, which means `prefix` is not a multiple
    // of 8 and so `whole` is strictly inside the address.
    let keep = 0xffu8 << (8 - bits);
    (network[whole] ^ ip[whole]) & keep == 0
}
