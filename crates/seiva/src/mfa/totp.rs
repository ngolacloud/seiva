//! RFC 6238 TOTP, over RFC 4226 HOTP.
//!
//! Nothing cryptographic is written here: the HMAC comes from `hmac`, the hash
//! from `sha1`/`sha2`, the base32 from `data-encoding` and the comparison from
//! `subtle`. What this module owns is the part a framework has to get right once
//! — the time-step arithmetic, the skew window, and the refusal to compare a code
//! with `==`.

use std::fmt;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use data_encoding::BASE32_NOPAD;
use hmac::{Hmac, Mac};
use subtle::ConstantTimeEq;

/// The hash a TOTP code is derived with.
///
/// `Sha1` is the default and, in practice, the only interoperable choice: every
/// authenticator app implements it and most ignore the `algorithm` parameter of
/// the provisioning URI entirely. That is not a weakness here — RFC 6238's
/// construction is HMAC, and HMAC-SHA1's security does not rest on SHA-1's
/// collision resistance, which is the property that fell.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum Algorithm {
    /// HMAC-SHA1. The interoperable default.
    #[default]
    Sha1,
    /// HMAC-SHA256. Stronger on paper; many authenticator apps silently compute
    /// SHA-1 anyway, which shows up as "the code never matches".
    Sha256,
}

impl Algorithm {
    /// The spelling the `otpauth://` URI uses.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Algorithm::Sha1 => "SHA1",
            Algorithm::Sha256 => "SHA256",
        }
    }
}

impl fmt::Display for Algorithm {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// The shared secret.
///
/// This is a **credential**, not an identifier: anyone holding it can mint valid
/// codes forever. It is therefore never rendered — `Debug` shows the length and
/// nothing else — and the enrolment flow returns it exactly once, inside the
/// provisioning URI, and never again.
#[derive(Clone, PartialEq, Eq)]
pub struct TotpSecret(Vec<u8>);

/// The shortest secret RFC 4226 permits (128 bits).
pub const MIN_SECRET_BYTES: usize = 16;

/// What the framework generates: 160 bits, RFC 4226's recommendation, and the
/// length every authenticator app handles.
pub const RECOMMENDED_SECRET_BYTES: usize = 20;

impl TotpSecret {
    /// Wraps existing secret bytes.
    ///
    /// # Errors
    ///
    /// [`TotpError::SecretTooShort`] below [`MIN_SECRET_BYTES`]. A short secret is
    /// refused rather than padded: padding would make a weak secret look like a
    /// strong one in every later check.
    pub fn new(bytes: impl Into<Vec<u8>>) -> Result<Self, TotpError> {
        let bytes = bytes.into();
        if bytes.len() < MIN_SECRET_BYTES {
            return Err(TotpError::SecretTooShort(bytes.len()));
        }
        Ok(Self(bytes))
    }

    /// Draws [`RECOMMENDED_SECRET_BYTES`] from the OS CSPRNG.
    ///
    /// # Errors
    ///
    /// [`TotpError::Entropy`] if the OS refuses. Nothing is invented from a
    /// fallback source: a predictable TOTP secret is a bypass of the whole factor.
    pub fn generate() -> Result<Self, TotpError> {
        let mut bytes = vec![0_u8; RECOMMENDED_SECRET_BYTES];
        getrandom::fill(&mut bytes).map_err(|error| TotpError::Entropy(error.to_string()))?;
        Ok(Self(bytes))
    }

    /// Decodes a base32 secret, as an authenticator app or an export would carry
    /// it. Padding and lower case are accepted, since both appear in the wild.
    ///
    /// # Errors
    ///
    /// [`TotpError::SecretNotBase32`] or [`TotpError::SecretTooShort`].
    pub fn from_base32(text: &str) -> Result<Self, TotpError> {
        let normalised: String = text
            .chars()
            .filter(|c| !c.is_whitespace() && *c != '=')
            .flat_map(char::to_uppercase)
            .collect();
        let bytes = BASE32_NOPAD
            .decode(normalised.as_bytes())
            .map_err(|_| TotpError::SecretNotBase32)?;
        Self::new(bytes)
    }

    /// The base32 form, for the provisioning URI.
    ///
    /// This is the credential in plain text. It belongs in exactly one place: the
    /// one-time `otpauth://` URI the user scans. It must not be logged, stored
    /// unsealed, or returned by any API after enrolment.
    #[must_use]
    pub fn to_base32(&self) -> String {
        BASE32_NOPAD.encode(&self.0)
    }

    /// The raw bytes, for sealing before storage.
    #[must_use]
    pub fn as_bytes(&self) -> &[u8] {
        &self.0
    }

    /// How many bytes the secret has.
    #[must_use]
    pub fn len(&self) -> usize {
        self.0.len()
    }

    /// Whether the secret is empty. It never is — [`new`](Self::new) refuses one.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
}

impl fmt::Debug for TotpSecret {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "TotpSecret(<{} bytes, redacted>)", self.0.len())
    }
}

/// Why a TOTP operation failed.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum TotpError {
    /// The secret is below [`MIN_SECRET_BYTES`].
    SecretTooShort(usize),
    /// The secret is not valid base32.
    SecretNotBase32,
    /// The OS refused to supply entropy.
    Entropy(String),
    /// The code is not the configured number of decimal digits. Checked before
    /// any HMAC, so a malformed code costs nothing.
    MalformedCode,
    /// The time is before the Unix epoch, which no step arithmetic can represent.
    TimeBeforeEpoch,
}

impl fmt::Display for TotpError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            TotpError::SecretTooShort(len) => write!(
                f,
                "a TOTP secret must be at least {MIN_SECRET_BYTES} bytes, got {len}"
            ),
            TotpError::SecretNotBase32 => f.write_str("the TOTP secret is not valid base32"),
            TotpError::Entropy(why) => write!(f, "the OS refused entropy for a TOTP secret: {why}"),
            TotpError::MalformedCode => {
                f.write_str("a TOTP code must be exactly the configured number of decimal digits")
            }
            TotpError::TimeBeforeEpoch => f.write_str("the clock reads before the Unix epoch"),
        }
    }
}

impl std::error::Error for TotpError {}

/// The parameters a code is computed under. Both sides must agree on all of them.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Totp {
    digits: u32,
    step: Duration,
    algorithm: Algorithm,
}

impl Totp {
    /// The RFC 6238 defaults every authenticator app assumes: six digits, a
    /// thirty-second step, HMAC-SHA1.
    #[must_use]
    pub fn standard() -> Self {
        Self {
            digits: 6,
            step: Duration::from_secs(30),
            algorithm: Algorithm::Sha1,
        }
    }

    /// Sets the digit count, clamped to 6–8 — the range RFC 4226 defines and apps
    /// render. Anything else produces codes a user's app cannot show.
    #[must_use]
    pub fn digits(mut self, digits: u32) -> Self {
        self.digits = digits.clamp(6, 8);
        self
    }

    /// Sets the time step, clamped to 15–120 seconds. Below that a code expires
    /// before a person can type it; above it, a glimpsed code stays valid too long.
    #[must_use]
    pub fn step(mut self, step: Duration) -> Self {
        self.step = step.clamp(Duration::from_secs(15), Duration::from_secs(120));
        self
    }

    /// Sets the hash.
    #[must_use]
    pub fn algorithm(mut self, algorithm: Algorithm) -> Self {
        self.algorithm = algorithm;
        self
    }

    /// How many digits a code has.
    #[must_use]
    pub fn digit_count(self) -> u32 {
        self.digits
    }

    /// The time step.
    #[must_use]
    pub fn time_step(self) -> Duration {
        self.step
    }

    /// The hash.
    #[must_use]
    pub fn hash(self) -> Algorithm {
        self.algorithm
    }

    /// The time-step counter for `at`.
    ///
    /// # Errors
    ///
    /// [`TotpError::TimeBeforeEpoch`] for a clock before 1970.
    pub fn counter_at(self, at: SystemTime) -> Result<u64, TotpError> {
        let since = at
            .duration_since(UNIX_EPOCH)
            .map_err(|_| TotpError::TimeBeforeEpoch)?;
        Ok(since.as_secs() / self.step.as_secs().max(1))
    }

    /// The code for a given counter.
    ///
    /// # Panics
    ///
    /// It does not, and the two places clippy sees cannot be reached: HMAC
    /// accepts a key of any length, so the `new_from_slice` never fails; and the
    /// dynamic-truncation offset is masked with `0x0f`, so it is at most 15,
    /// while the shortest digest here (SHA-1) is 20 bytes — `offset + 3` is
    /// therefore at most 18.
    #[must_use]
    pub fn code_for_counter(self, secret: &TotpSecret, counter: u64) -> String {
        let digest = match self.algorithm {
            Algorithm::Sha1 => {
                let mut mac = <Hmac<sha1::Sha1> as Mac>::new_from_slice(secret.as_bytes())
                    .expect("HMAC accepts a key of any length");
                mac.update(&counter.to_be_bytes());
                mac.finalize().into_bytes().to_vec()
            }
            Algorithm::Sha256 => {
                let mut mac = <Hmac<sha2::Sha256> as Mac>::new_from_slice(secret.as_bytes())
                    .expect("HMAC accepts a key of any length");
                mac.update(&counter.to_be_bytes());
                mac.finalize().into_bytes().to_vec()
            }
        };

        // RFC 4226 §5.3 dynamic truncation.
        let offset = (digest[digest.len() - 1] & 0x0f) as usize;
        let binary = u32::from_be_bytes([
            digest[offset] & 0x7f,
            digest[offset + 1],
            digest[offset + 2],
            digest[offset + 3],
        ]);
        let modulus = 10_u32.pow(self.digits);
        format!("{:0width$}", binary % modulus, width = self.digits as usize)
    }

    /// The code for `at`.
    ///
    /// # Errors
    ///
    /// [`TotpError::TimeBeforeEpoch`].
    pub fn code_at(self, secret: &TotpSecret, at: SystemTime) -> Result<String, TotpError> {
        Ok(self.code_for_counter(secret, self.counter_at(at)?))
    }

    /// Finds the counter `code` was computed for, searching `at`'s step and
    /// `skew` steps either side, and refusing any counter at or below
    /// `last_accepted`.
    ///
    /// The refusal is what makes a one-time password one-time. Without it a code
    /// glimpsed over a shoulder stays valid for the rest of its step — and with a
    /// skew window, for the rest of several. `last_accepted` is `None` only for a
    /// factor that has never been used.
    ///
    /// The comparison is constant-time: a code is a secret for its step, and a
    /// `==` on a `String` leaks how many leading digits were right, which over
    /// many attempts is a six-digit search reduced to sixty.
    ///
    /// # Errors
    ///
    /// [`TotpError::MalformedCode`] for a code of the wrong shape — checked before
    /// any HMAC, so junk costs nothing — or [`TotpError::TimeBeforeEpoch`].
    pub fn find_counter(
        self,
        secret: &TotpSecret,
        code: &str,
        at: SystemTime,
        skew: u32,
        last_accepted: Option<u64>,
    ) -> Result<Option<u64>, TotpError> {
        if code.len() != self.digits as usize || !code.bytes().all(|b| b.is_ascii_digit()) {
            return Err(TotpError::MalformedCode);
        }

        let current = self.counter_at(at)?;
        let skew = u64::from(skew);
        let lowest = current.saturating_sub(skew);
        let highest = current.saturating_add(skew);

        // Every candidate is checked, with no early return: breaking out at the
        // first match would make the verification time report WHICH step matched,
        // and a step maps to a wall-clock instant.
        let mut found = None;
        for counter in lowest..=highest {
            if last_accepted.is_some_and(|last| counter <= last) {
                continue;
            }
            let candidate = self.code_for_counter(secret, counter);
            if candidate.as_bytes().ct_eq(code.as_bytes()).into() {
                found = Some(counter);
            }
        }
        Ok(found)
    }
}

impl Default for Totp {
    fn default() -> Self {
        Self::standard()
    }
}
