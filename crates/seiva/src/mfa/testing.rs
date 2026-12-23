//! Doubles for the stores, the hasher and — explicitly — a sealer that does not
//! seal.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use seiva_core::ports::{BoxError, PortResult, RateLimitDecision, RateLimitStore};

use crate::mfa::admin::{enrolment_page_size, EnrolmentDirectory};
use crate::mfa::{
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
/// [`KeyRingSealer`](crate::mfa::kms::KeyRingSealer), behind the `kms` feature.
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
impl EnrolmentDirectory for InMemoryMfaSecretStore {
    /// Sorted by subject, which is what makes `after` a cursor rather than a
    /// guess: an offset into a `HashMap`'s own order would show the same person
    /// twice the moment anybody enrolled.
    async fn enrolled(&self, after: Option<&str>, limit: usize) -> PortResult<Vec<String>> {
        let factors = self
            .factors
            .lock()
            .expect("the in-memory MFA store is poisoned");
        let mut subjects: Vec<String> = factors.keys().cloned().collect();
        drop(factors);
        subjects.sort_unstable();
        Ok(subjects
            .into_iter()
            .filter(|s| after.is_none_or(|cursor| s.as_str() > cursor))
            .take(enrolment_page_size(limit))
            .collect())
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
/// production composition root wires `seiva::auth`'s `PasswordHashers` instead; the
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

/// What a [`ScriptedRateLimitStore`] answers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LimiterScript {
    /// Every check is within budget.
    Permit,
    /// Every check is over budget, with this `retry_after`.
    Limit(Duration),
    /// Every check fails, as a limiter that cannot be reached does.
    Fail(String),
}

/// A [`RateLimitStore`] double that answers from a script and records every
/// call.
///
/// Counts nothing. Its point is to let a test assert on **what the throttle
/// asked for** — the key, the limit and the window — and on what the factor does
/// with each answer, neither of which a counting store can show without waiting
/// for a real window to roll over. For the counting behaviour itself use
/// `seiva_core::testing::InMemoryRateLimitStore`.
///
/// The script can be changed mid-test with [`set_script`](Self::set_script), so
/// one factor can be enrolled against a healthy limiter and then asked to
/// verify against one that has gone down.
#[derive(Clone)]
pub struct ScriptedRateLimitStore {
    script: Arc<Mutex<LimiterScript>>,
    calls: Arc<Mutex<Vec<(String, u32, Duration)>>>,
}

impl ScriptedRateLimitStore {
    /// Permits everything.
    #[must_use]
    pub fn permitting() -> Self {
        Self::new(LimiterScript::Permit)
    }

    /// Refuses everything, reporting `retry_after`.
    #[must_use]
    pub fn limiting(retry_after: Duration) -> Self {
        Self::new(LimiterScript::Limit(retry_after))
    }

    /// Fails every check, as an unreachable limiter does.
    #[must_use]
    pub fn failing(reason: impl Into<String>) -> Self {
        Self::new(LimiterScript::Fail(reason.into()))
    }

    /// A store answering `script`.
    #[must_use]
    pub fn new(script: LimiterScript) -> Self {
        Self {
            script: Arc::new(Mutex::new(script)),
            calls: Arc::new(Mutex::new(Vec::new())),
        }
    }

    /// Changes what every later check answers.
    ///
    /// # Panics
    ///
    /// If another thread panicked while holding the lock.
    pub fn set_script(&self, script: LimiterScript) {
        *self.script.lock().expect("limiter double poisoned") = script;
    }

    /// Every `(key, limit, window)` it was asked, in order.
    ///
    /// # Panics
    ///
    /// If another thread panicked while holding the lock.
    #[must_use]
    pub fn calls(&self) -> Vec<(String, u32, Duration)> {
        self.calls.lock().expect("limiter double poisoned").clone()
    }

    /// Just the keys, in order.
    ///
    /// # Panics
    ///
    /// If another thread panicked while holding the lock.
    #[must_use]
    pub fn keys(&self) -> Vec<String> {
        self.calls().into_iter().map(|(key, _, _)| key).collect()
    }
}

#[async_trait]
impl RateLimitStore for ScriptedRateLimitStore {
    async fn check(
        &self,
        key: &str,
        limit: u32,
        window: Duration,
    ) -> PortResult<RateLimitDecision> {
        self.calls
            .lock()
            .expect("limiter double poisoned")
            .push((key.to_owned(), limit, window));
        let script = self.script.lock().expect("limiter double poisoned").clone();
        match script {
            LimiterScript::Permit => Ok(RateLimitDecision::Permitted),
            LimiterScript::Limit(retry_after) => Ok(RateLimitDecision::Limited { retry_after }),
            LimiterScript::Fail(reason) => Err(reason.into()),
        }
    }
}
