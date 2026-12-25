//! The envelope address: an address that cannot carry a header into a message.
//!
//! Every field that reaches a header is validated **here**, at construction, so
//! no code downstream has to remember to check. ADR 0041 names header injection
//! as a real attack: a display name or a recipient built from user input and
//! containing `\r\n` can open a second header — a hidden `Bcc:`, a forged
//! `From:` — in a message that is otherwise perfectly well-formed.

use core::fmt;

use crate::mail::MailError;

/// One envelope address, with an optional display name.
///
/// Built only through [`Address::new`] or [`Address::named`], both of which
/// refuse anything that could become a header.
#[derive(Clone, PartialEq, Eq, Hash)]
pub struct Address {
    address: String,
    name: Option<String>,
}

impl Address {
    /// A bare address, with no display name.
    ///
    /// # Errors
    ///
    /// [`MailError::InvalidAddress`] if `address` is empty, carries a control
    /// character or whitespace, or is not `local@domain` with both halves
    /// non-empty.
    pub fn new(address: impl Into<String>) -> Result<Self, MailError> {
        let address = address.into();
        check_address(&address)?;
        Ok(Self {
            address,
            name: None,
        })
    }

    /// An address with a display name.
    ///
    /// # Errors
    ///
    /// [`MailError::InvalidAddress`] if the address is malformed, or
    /// [`MailError::InvalidHeaderValue`] if the display name carries a control
    /// character — the injection vector the ADR calls out by name.
    pub fn named(name: impl Into<String>, address: impl Into<String>) -> Result<Self, MailError> {
        let name = name.into();
        let address = address.into();
        check_address(&address)?;
        if name.is_empty() {
            return Err(MailError::InvalidHeaderValue {
                header: "From".into(),
            });
        }
        check_header_text(&name).map_err(|()| MailError::InvalidHeaderValue {
            header: "From".into(),
        })?;
        Ok(Self {
            address,
            name: Some(name),
        })
    }

    /// The address itself, without the display name.
    #[must_use]
    pub fn address(&self) -> &str {
        &self.address
    }

    /// The display name, if one was given.
    #[must_use]
    pub fn name(&self) -> Option<&str> {
        self.name.as_deref()
    }

    /// The domain half, which a deliverability pre-check resolves.
    #[must_use]
    pub fn domain(&self) -> &str {
        // `check_address` proved there is exactly one `@` with a non-empty tail.
        self.address
            .split_once('@')
            .map_or(&self.address[..], |(_, domain)| domain)
    }
}

impl fmt::Display for Address {
    /// Renders `Name <local@domain>`, or the bare address when unnamed.
    ///
    /// Safe to write into a header: neither half can hold a control character,
    /// because neither constructor accepts one.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match &self.name {
            Some(name) => write!(f, "{name} <{}>", self.address),
            None => f.write_str(&self.address),
        }
    }
}

impl fmt::Debug for Address {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Address({self})")
    }
}

/// Rejects anything that is not a plausible, header-safe `local@domain`.
///
/// This is deliberately **narrower** than RFC 5322: quoted local parts and
/// bracketed address literals are refused. A framework that accepts a shape it
/// cannot safely render is worse than one that refuses a rare valid address.
fn check_address(address: &str) -> Result<(), MailError> {
    let invalid = || MailError::InvalidAddress {
        address: redact(address),
    };
    if address.is_empty() || address.len() > MAX_ADDRESS_BYTES {
        return Err(invalid());
    }
    check_header_text(address).map_err(|()| invalid())?;
    if address.chars().any(char::is_whitespace) {
        return Err(invalid());
    }
    let Some((local, domain)) = address.split_once('@') else {
        return Err(invalid());
    };
    if local.is_empty() || domain.is_empty() || domain.contains('@') {
        return Err(invalid());
    }
    // A domain with no dot is legal on a LAN and useless in transactional mail;
    // a leading or trailing dot is never legal anywhere.
    if domain.starts_with('.') || domain.ends_with('.') || domain.contains("..") {
        return Err(invalid());
    }
    Ok(())
}

/// The longest address this module will build. RFC 5321 caps a path at 254
/// octets; anything longer is a payload, not an address.
const MAX_ADDRESS_BYTES: usize = 254;

/// Whether `text` is safe to place in a header.
///
/// Refuses every ASCII control character — which covers `\r` and `\n`, the
/// injection vector — and also DEL and the Unicode C1 range, which some agents
/// transcode back into C0.
///
/// # Errors
///
/// `Err(())` when the text carries a control character. The caller turns that
/// into the error naming *its* field, so the refusal says which header was
/// refused without this function knowing about headers.
pub(crate) fn check_header_text(text: &str) -> Result<(), ()> {
    if text.chars().any(|c| c.is_control() || c == '\u{7f}') {
        return Err(());
    }
    Ok(())
}

/// What an error message may repeat back about a refused address.
///
/// A refused address is attacker-controlled input: echoing it whole into a log
/// line would carry the very bytes that were refused into another sink. Only the
/// length and the shape survive.
fn redact(address: &str) -> String {
    let control = address.chars().filter(|c| c.is_control()).count();
    format!("<{} bytes, {control} control>", address.len())
}
