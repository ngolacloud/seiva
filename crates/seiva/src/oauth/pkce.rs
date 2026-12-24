//! PKCE (RFC 7636), `S256` only.

use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine as _;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

/// The shortest `code_verifier` RFC 7636 allows.
pub const VERIFIER_MIN: usize = 43;

/// The longest `code_verifier` RFC 7636 allows.
pub const VERIFIER_MAX: usize = 128;

/// Why a PKCE parameter was refused.
#[derive(Debug, PartialEq, Eq)]
pub enum PkceError {
    /// `code_challenge_method` was absent or not `S256`.
    ///
    /// `plain` is refused rather than supported: it lets anyone who sees the
    /// authorization request replay it, which is the attack PKCE exists to stop.
    /// OAuth 2.1 removes it.
    MethodNotS256,
    /// `code_challenge` was absent or empty. OAuth 2.1 makes PKCE mandatory for
    /// every client, public and confidential alike.
    ChallengeMissing,
    /// `code_challenge` is not 43 characters of base64url-nopad — the only shape
    /// a SHA-256 digest can take.
    ChallengeMalformed,
    /// `code_verifier` is shorter than [`VERIFIER_MIN`] or longer than
    /// [`VERIFIER_MAX`].
    VerifierLength(usize),
    /// `code_verifier` holds a character outside RFC 7636's unreserved set
    /// (`A-Z`, `a-z`, `0-9`, `-`, `.`, `_`, `~`).
    VerifierCharset,
}

impl std::fmt::Display for PkceError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::MethodNotS256 => write!(f, "code_challenge_method must be S256"),
            Self::ChallengeMissing => write!(f, "code_challenge is required"),
            Self::ChallengeMalformed => write!(f, "code_challenge is not a base64url SHA-256"),
            Self::VerifierLength(n) => write!(
                f,
                "code_verifier is {n} characters, outside {VERIFIER_MIN}..={VERIFIER_MAX}"
            ),
            Self::VerifierCharset => {
                write!(
                    f,
                    "code_verifier holds a character outside the unreserved set"
                )
            }
        }
    }
}

impl std::error::Error for PkceError {}

/// A validated `S256` code challenge, as the client sent it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PkceChallenge(String);

impl PkceChallenge {
    /// Validate a `code_challenge` / `code_challenge_method` pair.
    ///
    /// # Errors
    ///
    /// [`PkceError::MethodNotS256`] for anything but `S256`,
    /// [`PkceError::ChallengeMissing`] for an empty challenge, or
    /// [`PkceError::ChallengeMalformed`] for a challenge that is not a
    /// base64url-nopad SHA-256 digest.
    pub fn new(challenge: &str, method: Option<&str>) -> Result<Self, PkceError> {
        if method != Some("S256") {
            return Err(PkceError::MethodNotS256);
        }
        if challenge.is_empty() {
            return Err(PkceError::ChallengeMissing);
        }
        // A SHA-256 digest is 32 bytes, which is exactly 43 base64url-nopad
        // characters. Anything else cannot be one, whatever it decodes to.
        if challenge.len() != 43 || URL_SAFE_NO_PAD.decode(challenge).map(|d| d.len()) != Ok(32) {
            return Err(PkceError::ChallengeMalformed);
        }
        Ok(Self(challenge.to_owned()))
    }

    /// The challenge as the client sent it.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// Whether `verifier` is the pre-image of this challenge.
    ///
    /// The verifier is validated first: a verifier outside RFC 7636's length or
    /// character set is refused as malformed rather than hashed, so a client
    /// cannot smuggle an arbitrary byte string through the comparison.
    ///
    /// # Errors
    ///
    /// [`PkceError::VerifierLength`] or [`PkceError::VerifierCharset`] if the
    /// verifier is not well-formed. A well-formed verifier that does not match
    /// returns `Ok(false)`.
    pub fn verify(&self, verifier: &str) -> Result<bool, PkceError> {
        let len = verifier.chars().count();
        if !(VERIFIER_MIN..=VERIFIER_MAX).contains(&len) {
            return Err(PkceError::VerifierLength(len));
        }
        if !verifier
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.' | b'_' | b'~'))
        {
            return Err(PkceError::VerifierCharset);
        }
        Ok(challenge_for(verifier) == self.0)
    }
}

/// `BASE64URL-NOPAD(SHA256(ASCII(verifier)))` — the `S256` transform of RFC 7636,
/// for a client or a test that needs to produce a challenge.
#[must_use]
pub fn challenge_for(verifier: &str) -> String {
    let digest = Sha256::digest(verifier.as_bytes());
    URL_SAFE_NO_PAD.encode(digest)
}
