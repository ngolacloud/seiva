//! The validated `Idempotency-Key` (ADR 0011), as transport-neutral data.
//!
//! The key travels on the request context ([`Ctx`](super::Ctx)), so it lives
//! beside it in the core. The HTTP half — the extractor that reads the header,
//! the scoped key and the fingerprint — stays in `seiva::http`, which re-exports
//! these items at their old paths.

use http::StatusCode;

use super::{problem_type, Problem};

/// The header carrying the client's idempotency key.
pub const IDEMPOTENCY_HEADER: &str = "idempotency-key";

/// The maximum accepted key length (bytes). Longer keys are rejected `400`, so a
/// client cannot store unbounded data under a key.
pub const MAX_KEY_LEN: usize = 255;

/// A validated `Idempotency-Key`: non-empty, at most [`MAX_KEY_LEN`] bytes, and
/// visible ASCII only (`0x21..=0x7E`) so it cannot smuggle control characters or
/// whitespace into a header or a storage key.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IdempotencyKey(String);

impl IdempotencyKey {
    /// Validates `raw` into a key, or a `400` [`Problem`] explaining why not.
    ///
    /// # Errors
    ///
    /// Returns a `400` problem when the key is empty, too long, or contains a
    /// byte outside visible ASCII.
    pub fn parse(raw: &str) -> Result<Self, Problem> {
        if raw.is_empty() {
            return Err(bad_key("the Idempotency-Key must not be empty"));
        }
        if raw.len() > MAX_KEY_LEN {
            return Err(bad_key("the Idempotency-Key is too long (max 255 bytes)"));
        }
        if !raw.bytes().all(|b| (0x21..=0x7e).contains(&b)) {
            return Err(bad_key(
                "the Idempotency-Key must be visible ASCII with no spaces or control characters",
            ));
        }
        Ok(Self(raw.to_owned()))
    }

    /// The validated key as a string slice.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

fn bad_key(detail: &str) -> Problem {
    Problem::new(StatusCode::BAD_REQUEST, "Bad Idempotency-Key")
        .with_type(problem_type::IDEMPOTENCY_KEY_INVALID)
        .with_detail(detail)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_key_is_validated() {
        assert!(IdempotencyKey::parse("abc-123_XYZ").is_ok());
        assert!(IdempotencyKey::parse("").is_err(), "empty rejected");
        assert!(
            IdempotencyKey::parse(&"x".repeat(MAX_KEY_LEN + 1)).is_err(),
            "over-long rejected"
        );
        assert!(
            IdempotencyKey::parse("has space").is_err(),
            "space rejected"
        );
        assert!(
            IdempotencyKey::parse("ctl\u{7}").is_err(),
            "control rejected"
        );
        assert_eq!(IdempotencyKey::parse("k1").unwrap().as_str(), "k1");
    }
}
