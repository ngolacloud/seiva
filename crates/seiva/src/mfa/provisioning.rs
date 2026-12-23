//! The one-time `otpauth://` provisioning URI an authenticator app scans.

use std::fmt;

use crate::mfa::totp::{Totp, TotpSecret};

/// What an authenticator app shows beside the code.
///
/// The issuer appears twice in the URI — once in the label path and once as a
/// query parameter — because apps disagree about which they read. Both are
/// percent-encoded; a colon in either would otherwise split the label and show
/// the account under the wrong issuer.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Provisioning {
    issuer: String,
    account: String,
}

/// Why a provisioning URI could not be built.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum ProvisioningError {
    /// The issuer was empty or whitespace-only.
    MissingIssuer,
    /// The account was empty or whitespace-only.
    MissingAccount,
}

impl fmt::Display for ProvisioningError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ProvisioningError::MissingIssuer => f.write_str("the issuer must not be empty"),
            ProvisioningError::MissingAccount => f.write_str("the account must not be empty"),
        }
    }
}

impl std::error::Error for ProvisioningError {}

impl Provisioning {
    /// An issuer/account pair.
    ///
    /// # Errors
    ///
    /// [`ProvisioningError`] when either is empty or whitespace-only.
    pub fn new(
        issuer: impl Into<String>,
        account: impl Into<String>,
    ) -> Result<Self, ProvisioningError> {
        let issuer = issuer.into();
        let account = account.into();
        if issuer.trim().is_empty() {
            return Err(ProvisioningError::MissingIssuer);
        }
        if account.trim().is_empty() {
            return Err(ProvisioningError::MissingAccount);
        }
        Ok(Self { issuer, account })
    }

    /// The issuer, as given.
    #[must_use]
    pub fn issuer(&self) -> &str {
        &self.issuer
    }

    /// The account, as given.
    #[must_use]
    pub fn account(&self) -> &str {
        &self.account
    }

    /// The `otpauth://totp/...` URI, carrying the secret in base32.
    ///
    /// **This string is the credential.** It is returned once, at enrolment, for
    /// the interface to render as a QR code, and must never be logged, stored or
    /// returned again. The crate does not help with that beyond saying so: a
    /// `String` cannot refuse to be printed.
    #[must_use]
    pub fn uri(&self, secret: &TotpSecret, totp: Totp) -> String {
        let label = format!(
            "{}:{}",
            percent_encode(&self.issuer),
            percent_encode(&self.account)
        );
        format!(
            "otpauth://totp/{label}?secret={}&issuer={}&algorithm={}&digits={}&period={}",
            secret.to_base32(),
            percent_encode(&self.issuer),
            totp.hash(),
            totp.digit_count(),
            totp.time_step().as_secs(),
        )
    }
}

/// Percent-encodes everything outside the unreserved set of RFC 3986.
///
/// Deliberately strict rather than clever: the alternative is a dependency, and
/// the set of characters a label may carry is small enough that "encode unless
/// unreserved" is both correct and obviously correct. A `:` in an issuer is the
/// case that matters — unencoded it splits the label.
fn percent_encode(value: &str) -> String {
    use std::fmt::Write as _;
    let mut out = String::with_capacity(value.len());
    for byte in value.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'.' | b'_' | b'~') {
            out.push(byte as char);
        } else {
            let _ = write!(out, "%{byte:02X}");
        }
    }
    out
}
