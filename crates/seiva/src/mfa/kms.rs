//! The real sealer: `seiva::kms`'s key ring, bound to associated data.
//!
//! Behind the `kms` feature, so a service that never enrols a second factor does
//! not link AES-GCM and a key ring. With the feature on, this is the only sealer
//! that actually encrypts, and the ADR's "the secret is encrypted at rest" is a
//! fact rather than an intention.

use seiva_core::ports::BoxError;
use crate::kms::{Aad, KeyRing};

use crate::mfa::{SealedSecret, SecretSealer, TotpSecret};

/// The purpose every TOTP secret is sealed under.
///
/// It goes into the associated data, so a blob sealed for a TOTP secret cannot be
/// opened as anything else even with the same key — the purpose is part of what
/// the AEAD authenticates.
pub const PURPOSE: &str = "identity.totp";

/// Seals a TOTP secret with a `seiva::kms` key ring.
pub struct KeyRingSealer {
    ring: KeyRing,
    organisation: String,
}

impl KeyRingSealer {
    /// A sealer over `ring` for `organisation`.
    ///
    /// The organisation is bound into the associated data, so a sealed secret
    /// cannot be replayed across tenants: a blob lifted from one organisation's
    /// table will not open under another's, even though both use the same ring.
    #[must_use]
    pub fn new(ring: KeyRing, organisation: impl Into<String>) -> Self {
        Self {
            ring,
            organisation: organisation.into(),
        }
    }

    fn aad(&self, record: &str) -> Result<Aad, BoxError> {
        Aad::new(&self.organisation, PURPOSE, record).map_err(Into::into)
    }
}

impl SecretSealer for KeyRingSealer {
    fn seal(&self, record: &str, secret: &TotpSecret) -> Result<SealedSecret, BoxError> {
        let aad = self.aad(record)?;
        Ok(SealedSecret::new(self.ring.seal(&aad, secret.as_bytes())?))
    }

    fn open(&self, record: &str, sealed: &SealedSecret) -> Result<TotpSecret, BoxError> {
        let aad = self.aad(record)?;
        let plain = self.ring.open(&aad, sealed.as_str())?;
        Ok(TotpSecret::new(plain.to_vec())?)
    }
}
