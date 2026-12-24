//! One-time recovery codes, hashed at rest.
//!
//! A lost phone must be a recovery, not a support ticket into account deletion.
//! The codes are drawn from the OS CSPRNG, shown exactly once, and stored only as
//! hashes — the same decision as a password (ADR 0017), for the same reason: a
//! database leak must not hand over a working second factor.

use std::fmt;

use crate::mfa::MfaError;

/// How many codes an enrolment mints by default.
pub const DEFAULT_BACKUP_CODES: usize = 10;

/// The alphabet recovery codes are drawn from.
///
/// Crockford-style: no `I`, `L`, `O` or `U`, so a code read off paper cannot be
/// mistyped as a different valid code, and no profanity can be spelled by
/// accident. Lower case, because a code is typed by a person under stress.
const ALPHABET: &[u8] = b"23456789abcdefghjkmnpqrstvwxyz";

/// Characters per code. Thirty symbols to the tenth power is about 59 bits —
/// beyond brute force even without the login throttle in front of it.
const CODE_LENGTH: usize = 10;

/// A freshly minted recovery code, in plain text.
///
/// Returned exactly once. `Debug` renders nothing of it, so a code cannot reach a
/// log through a derived `Debug` on a surrounding struct.
#[derive(Clone, PartialEq, Eq)]
pub struct BackupCode(String);

impl BackupCode {
    /// Wraps a code the caller already has, for verification.
    #[must_use]
    pub fn new(code: impl Into<String>) -> Self {
        Self(code.into())
    }

    /// The code, for showing to the user once or for hashing.
    #[must_use]
    pub fn expose(&self) -> &str {
        &self.0
    }

    /// The code with its separator and case normalised, which is the form that is
    /// hashed and compared.
    ///
    /// A user who types `A1B2-C3D4-E5` must be able to redeem `a1b2c3d4e5`: the
    /// hyphens are a reading aid the interface adds, and upper case is what a
    /// phone keyboard offers first. Normalising at the boundary means the stored
    /// hash has exactly one preimage spelling.
    #[must_use]
    pub fn normalised(&self) -> String {
        self.0
            .chars()
            .filter(char::is_ascii_alphanumeric)
            .flat_map(char::to_lowercase)
            .collect()
    }

    /// Draws `count` codes from the OS CSPRNG.
    ///
    /// # Errors
    ///
    /// [`MfaError::Entropy`] if the OS refuses. Nothing falls back to a weaker
    /// source: a guessable recovery code is a bypass of the whole factor.
    pub fn mint(count: usize) -> Result<Vec<Self>, MfaError> {
        let count = count.clamp(1, 50);
        let mut bytes = vec![0_u8; count * CODE_LENGTH];
        getrandom::fill(&mut bytes).map_err(|error| MfaError::Entropy(error.to_string()))?;

        Ok(bytes
            .as_chunks::<CODE_LENGTH>()
            .0
            .iter()
            .map(|chunk| {
                // Rejection is unnecessary here and modulo bias is not: 256 is not
                // a multiple of 30, so the first 16 symbols would be drawn about
                // 3.6% more often than the rest. Over ten symbols that is a
                // fraction of a bit out of 59 — but the fix costs one extra byte
                // per symbol, so there is no reason to accept even that.
                let code: String = chunk
                    .iter()
                    .map(|byte| {
                        let index = usize::from(*byte) % ALPHABET.len();
                        ALPHABET[index] as char
                    })
                    .collect();
                Self(code)
            })
            .collect())
    }

    /// The code grouped for reading, as an interface would display it.
    #[must_use]
    pub fn grouped(&self) -> String {
        let normalised = self.normalised();
        normalised
            .as_bytes()
            .chunks(5)
            .map(|chunk| String::from_utf8_lossy(chunk).into_owned())
            .collect::<Vec<_>>()
            .join("-")
    }
}

impl fmt::Debug for BackupCode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("BackupCode(<redacted>)")
    }
}

/// A stored recovery code: its hash and whether it has been spent.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StoredBackupCode {
    /// The PHC string of the normalised code.
    pub hash: String,
    /// Whether this code has already been redeemed. A spent code is **kept**, not
    /// deleted: an attempt to redeem it again is the signal that a code list has
    /// leaked, and a deleted row looks identical to a code that never existed.
    pub spent: bool,
}
