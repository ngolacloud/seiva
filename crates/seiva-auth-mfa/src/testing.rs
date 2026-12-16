//! Doubles for the stores, the hasher and — explicitly — a sealer that does not
//! seal.

use std::collections::HashMap;
use std::sync::Mutex;

use async_trait::async_trait;
use seiva_ports::{BoxError, PortResult};

use crate::{
    BackupCodeStore, CodeHasher, MfaFactor, MfaSecretStore, SealedSecret, SecretSealer,
    StoredBackupCode, TotpSecret,
};

/// A sealer that **does not encrypt anything.**
///
/// The name is the documentation. It exists so a test can exercise the enrolment
/// and verification flow without a key ring, and it is behind the `testing`
/// feature, which is off by default. If this type appears in a production
/// composition root, the TOTP secrets in that database are in the clear and
/// anyone who reads the table can mint valid codes forever. The real sealer is
/// [`KeyRingSealer`](crate::kms::KeyRingSealer), behind the `kms` feature.
pub struct NotSealed;

impl SecretSealer for NotSealed {
    fn seal(&self, _record: &str, secret: &TotpSecret) -> Result<SealedSecret, BoxError> {
        // The prefix is deliberately not `sv1:`: a blob from here must never be
        // mistaken, in a log or a migration, for one the key ring produced.
        Ok(SealedSecret::new(format!(
            "plain-not-sealed:{}",
            secret.to_base32()
        )))
    }

    fn open(&self, _record: &str, sealed: &SealedSecret) -> Result<TotpSecret, BoxError> {
        let encoded = sealed
            .as_str()
            .strip_prefix("plain-not-sealed:")
            .ok_or_else(|| -> BoxError { "not a NotSealed blob".into() })?;
        Ok(TotpSecret::from_base32(encoded)?)
    }
}

/// An in-memory secret store.
#[derive(Default)]
pub struct InMemoryMfaSecretStore {
    factors: Mutex<HashMap<String, MfaFactor>>,
}

impl InMemoryMfaSecretStore {
    /// An empty store.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// The stored counter for `subject`.
    ///
    /// # Panics
    ///
    /// If the lock is poisoned.
    #[must_use]
    pub fn counter(&self, subject: &str) -> Option<u64> {
        self.factors
            .lock()
            .expect("the in-memory MFA store is poisoned")
            .get(subject)
            .and_then(|factor| factor.last_counter)
    }

    /// The sealed blob for `subject`, to assert on its format.
    ///
    /// # Panics
    ///
    /// If the lock is poisoned.
    #[must_use]
    pub fn sealed(&self, subject: &str) -> Option<String> {
        self.factors
            .lock()
            .expect("the in-memory MFA store is poisoned")
            .get(subject)
            .map(|factor| factor.secret.as_str().to_string())
    }
}

#[async_trait]
impl MfaSecretStore for InMemoryMfaSecretStore {
    async fn get(&self, subject: &str) -> PortResult<Option<MfaFactor>> {
        Ok(self
            .factors
            .lock()
            .expect("the in-memory MFA store is poisoned")
            .get(subject)
            .cloned())
    }

    async fn arm(&self, subject: &str, factor: MfaFactor) -> PortResult<()> {
        self.factors
            .lock()
            .expect("the in-memory MFA store is poisoned")
            .insert(subject.to_string(), factor);
        Ok(())
    }

    async fn advance_counter(&self, subject: &str, counter: u64) -> PortResult<bool> {
        // The read and the write are under one lock, which is what a backend does
        // with one conditional UPDATE whose affected-row count it checks.
        let mut factors = self
            .factors
            .lock()
            .expect("the in-memory MFA store is poisoned");
        let Some(factor) = factors.get_mut(subject) else {
            return Ok(false);
        };
        if factor.last_counter.is_some_and(|last| counter <= last) {
            return Ok(false);
        }
        factor.last_counter = Some(counter);
        Ok(true)
    }

    async fn disarm(&self, subject: &str) -> PortResult<bool> {
        Ok(self
            .factors
            .lock()
            .expect("the in-memory MFA store is poisoned")
            .remove(subject)
            .is_some())
    }
}

/// An in-memory recovery-code store.
#[derive(Default)]
pub struct InMemoryBackupCodeStore {
    codes: Mutex<HashMap<String, Vec<StoredBackupCode>>>,
}

impl InMemoryBackupCodeStore {
    /// An empty store.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// How many codes are stored for `subject`, spent ones included.
    ///
    /// # Panics
    ///
    /// If the lock is poisoned.
    #[must_use]
    pub fn len(&self, subject: &str) -> usize {
        self.codes
            .lock()
            .expect("the in-memory backup-code store is poisoned")
            .get(subject)
            .map_or(0, Vec::len)
    }

    /// Whether `subject` has no codes at all.
    ///
    /// # Panics
    ///
    /// If the lock is poisoned.
    #[must_use]
    pub fn is_empty(&self, subject: &str) -> bool {
        self.len(subject) == 0
    }
}

#[async_trait]
impl BackupCodeStore for InMemoryBackupCodeStore {
    async fn replace(&self, subject: &str, codes: Vec<StoredBackupCode>) -> PortResult<()> {
        self.codes
            .lock()
            .expect("the in-memory backup-code store is poisoned")
            .insert(subject.to_string(), codes);
        Ok(())
    }

    async fn list(&self, subject: &str) -> PortResult<Vec<StoredBackupCode>> {
        Ok(self
            .codes
            .lock()
            .expect("the in-memory backup-code store is poisoned")
            .get(subject)
            .cloned()
            .unwrap_or_default())
    }

    async fn spend(&self, subject: &str, hash: &str) -> PortResult<bool> {
        let mut codes = self
            .codes
            .lock()
            .expect("the in-memory backup-code store is poisoned");
        let Some(list) = codes.get_mut(subject) else {
            return Ok(false);
        };
        let Some(code) = list.iter_mut().find(|code| code.hash == hash) else {
            return Ok(false);
        };
        if code.spent {
            return Ok(false);
        }
        code.spent = true;
        Ok(true)
    }
}

/// A hasher fast enough for a test.
///
/// **Not a password hash.** It is a labelled echo, so a test does not spend
/// Argon2's deliberate hundreds of milliseconds on each of ten recovery codes. A
/// production composition root wires `seiva-auth`'s `PasswordHashers` instead; the
/// prefix is here so a stored hash from this type is obvious on sight.
pub struct EchoHasher;

impl CodeHasher for EchoHasher {
    fn hash(&self, code: &str) -> Result<String, BoxError> {
        Ok(format!("$echo-not-a-hash${code}"))
    }

    fn verify(&self, code: &str, phc: &str) -> bool {
        phc == format!("$echo-not-a-hash${code}")
    }
}
