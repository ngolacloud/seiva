//! Rotating, revocable refresh tokens with reuse detection (ADR 0035).
//!
//! A refresh token is a high-entropy opaque secret, handed to the client **once**
//! at mint time and never persisted: the store keeps only its SHA-256 digest, so
//! a dump of that table hands an attacker nothing presentable.
//!
//! # One-time use is the whole design
//!
//! Every refresh spends the presented token and mints a successor in the same
//! **family**. A token therefore has exactly two states, and the second
//! presentation of a spent token is not a retry — it is the signal that the
//! secret leaked, because the legitimate client has already moved on to the
//! successor. [`RefreshTokens::rotate`] answers that by revoking the entire
//! family: the thief and the victim are both logged out, which is the correct
//! outcome when you cannot tell which one is presenting.
//!
//! ```text
//!   issue  ──▶ T1 (live)
//!   rotate(T1) ──▶ T1 spent, T2 (live)        same family
//!   rotate(T1) ──▶ reuse: the family is revoked, T2 dies with it
//! ```
//!
//! # A response that never arrived
//!
//! The client whose response was lost holds only the spent token, and its retry looks like
//! a theft. [`RefreshPolicy::retry_window`] accepts that retry for a few seconds, while the
//! successor is unused: the successor is revoked and another takes its place, so the family
//! still has one live token.
//!
//! The cost: a thief who presents the token inside the window, before its owner uses the
//! successor, is not noticed then. It is noticed when the owner next refreshes: a replaced
//! successor that somebody does hold is a reuse, and ends the session.
//!
//! # What this module does not do
//!
//! It mints the **refresh** half only: [`IssuedPair`] carries the moment the access
//! token should expire. [`AccessTokenIssuer`](crate::identity::AccessTokenIssuer) signs that
//! token, for a product that is its own identity provider.

use std::time::{Duration, SystemTime};

use seiva_core::ports::{Clock, Id, RefreshTokenRecord, RefreshTokenStore};

/// Per-organization refresh knobs (ADR 0035).
///
/// [`Default`] is a conservative starting point, not a recommendation for every
/// product: a 15-minute access token, a 14-day refresh token, a 90-day absolute
/// session cap, and mandatory rotation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RefreshPolicy {
    /// How long the access token the caller mints alongside should live.
    pub access_ttl: Duration,
    /// How long one refresh token is accepted before it must be rotated.
    pub refresh_ttl: Duration,
    /// The absolute lifetime of a session, however often it rotates. A rotation
    /// past this moment is refused even when the presented token is still inside
    /// its own `refresh_ttl` — this is what stops an endlessly rotated session
    /// from becoming a permanent credential.
    pub session_lifetime: Duration,
    /// When false, a spent token is merely rejected instead of taking its family
    /// down with it. Off by default, and off is the safe setting: it disables the
    /// theft signal, so it exists only for a migration window.
    pub rotation_mandatory: bool,
    /// For how long after a rotation the spent token may be presented again, while its
    /// successor is unused: the retry of a client that never got the response. Zero, the
    /// default, treats every second use as a theft. A few seconds are enough.
    ///
    /// The store must implement
    /// [`replace_unused`](seiva_core::ports::RefreshTokenStore::replace_unused).
    pub retry_window: Duration,
}

impl Default for RefreshPolicy {
    fn default() -> Self {
        Self {
            access_ttl: Duration::from_secs(15 * 60),
            refresh_ttl: Duration::from_secs(14 * 24 * 60 * 60),
            session_lifetime: Duration::from_secs(90 * 24 * 60 * 60),
            rotation_mandatory: true,
            retry_window: Duration::ZERO,
        }
    }
}

/// What a successful [`issue`](RefreshTokens::issue) or
/// [`rotate`](RefreshTokens::rotate) hands back.
///
/// `refresh_token` is the **only** time the plaintext secret exists outside the
/// client: it is not stored, and it cannot be recovered from the store.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IssuedPair {
    /// The plaintext refresh secret, to be returned to the client once.
    pub refresh_token: String,
    /// The new token's identifier.
    pub refresh_id: Id,
    /// The session this token belongs to.
    pub family_id: Id,
    /// When the refresh token stops being accepted.
    pub refresh_expires_at: SystemTime,
    /// When the access token the caller mints should expire.
    pub access_expires_at: SystemTime,
    /// The subject the session authenticates.
    pub subject: String,
    /// The tenant the session is scoped to, if any.
    pub tenant: Option<String>,
    /// The presented token was already spent, and [`RefreshPolicy::retry_window`] accepted
    /// it. Worth an audit entry: it is a lost response, or somebody else with the token.
    pub retried: bool,
}

/// Why a refresh was refused.
///
/// Every variant is a refusal: there is no "retry" answer, because a refresh that
/// is not accepted has changed no state the client can recover from.
#[derive(Debug)]
pub enum RefreshError {
    /// No record hashes to the presented secret.
    NotFound,
    /// The presented token is past its own expiry.
    Expired,
    /// The presented token, or its family, was revoked.
    Revoked,
    /// The presented token was already spent. The family named here has been
    /// revoked as a result; `revoked` counts the records that changed.
    ReuseDetected {
        /// The session taken down by the reuse.
        family_id: Id,
        /// How many records the revocation changed.
        revoked: u64,
    },
    /// The session hit its absolute lifetime cap: the client must authenticate
    /// again rather than rotate.
    SessionExpired,
    /// The OS entropy source failed. Refusing is the only safe answer — a
    /// predictable refresh token is worse than none.
    Entropy,
    /// The store failed.
    Store(Box<dyn std::error::Error + Send + Sync>),
}

impl std::fmt::Display for RefreshError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NotFound => write!(f, "unknown refresh token"),
            Self::Expired => write!(f, "refresh token expired"),
            Self::Revoked => write!(f, "refresh token revoked"),
            Self::ReuseDetected { family_id, revoked } => write!(
                f,
                "refresh token reuse detected: session {family_id:?} revoked ({revoked} records)"
            ),
            Self::SessionExpired => write!(f, "session lifetime exceeded"),
            Self::Entropy => write!(f, "the operating system's entropy source failed"),
            Self::Store(e) => write!(f, "refresh token store failed: {e}"),
        }
    }
}

impl std::error::Error for RefreshError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Store(e) => Some(&**e),
            _ => None,
        }
    }
}

/// How many bytes of OS entropy a refresh secret carries: 256 bits, the floor
/// ADR 0035 sets.
const SECRET_BYTES: usize = 32;

/// Issues, rotates and revokes refresh tokens over a [`RefreshTokenStore`].
///
/// The [`Clock`] is injected so a test proves expiry without sleeping, and so a
/// deployment can run on a clock that is not the host's.
pub struct RefreshTokens<S, C> {
    store: S,
    clock: C,
    policy: RefreshPolicy,
}

impl<S: RefreshTokenStore, C: Clock> RefreshTokens<S, C> {
    /// Build the service over a store, a clock and a policy.
    pub fn new(store: S, clock: C, policy: RefreshPolicy) -> Self {
        Self {
            store,
            clock,
            policy,
        }
    }

    /// The policy in force.
    pub fn policy(&self) -> &RefreshPolicy {
        &self.policy
    }

    /// Open a new session: a fresh family, its first refresh token, and the
    /// moment the caller's access token should expire.
    ///
    /// # Errors
    ///
    /// [`RefreshError::Entropy`] if the OS entropy source fails, or
    /// [`RefreshError::Store`] if the record cannot be persisted.
    pub async fn issue(
        &self,
        subject: &str,
        tenant: Option<&str>,
        device: Option<&str>,
    ) -> Result<IssuedPair, RefreshError> {
        let now = self.clock.now();
        let (pair, record) = self.mint(
            random_id()?,
            now + self.policy.session_lifetime,
            subject,
            tenant,
            device,
            now,
        )?;
        self.store
            .insert(&record)
            .await
            .map_err(RefreshError::Store)?;
        Ok(pair)
    }

    /// The record of `presented`, live or not, without spending it: for a caller that has a
    /// rule of its own to check before the rotation.
    ///
    /// # Errors
    ///
    /// [`RefreshError::Store`] if the store fails.
    pub async fn find(&self, presented: &str) -> Result<Option<RefreshTokenRecord>, RefreshError> {
        let hash = hex32(&crate::identity::token_digest(presented));
        let found = self.store.find_by_hash(&hash).await;
        found.map_err(RefreshError::Store)
    }

    /// Spend `presented` and mint its successor in the same family.
    ///
    /// The answers, in the order they are decided:
    ///
    /// 1. no record, or the record is revoked → refuse, and change nothing, unless it is a
    ///    successor that a retry replaced, which is a **reuse**;
    /// 2. the session is past its absolute cap → refuse with
    ///    [`SessionExpired`](RefreshError::SessionExpired), which says
    ///    "authenticate again" rather than "rotate again";
    /// 3. the token is past its own expiry → refuse;
    /// 4. the record was already spent, inside [`RefreshPolicy::retry_window`] and with its
    ///    successor unused → replace the successor and say so in [`IssuedPair::retried`];
    ///    otherwise → **reuse**: revoke the whole family and refuse (unless `rotation_mandatory` is off, which downgrades this to a
    ///    plain refusal);
    /// 5. otherwise → mark the presented token spent, mint a successor, return it.
    ///
    /// # Errors
    ///
    /// Any [`RefreshError`]; see the list above.
    pub async fn rotate(&self, presented: &str) -> Result<IssuedPair, RefreshError> {
        let record = self.find(presented).await?.ok_or(RefreshError::NotFound)?;

        let tolerant = !self.policy.retry_window.is_zero();
        if record.revoked {
            if !tolerant {
                return Err(RefreshError::Revoked);
            }
            // Revoked alone, in a session still open, is a successor that a retry replaced.
            // Its response did arrive, so two parties hold tokens of this session.
            return Err(match self.reused(record.family_id).await {
                RefreshError::ReuseDetected { revoked: 0, .. } => RefreshError::Revoked,
                refusal => refusal,
            });
        }
        let now = self.clock.now();
        // The session cap is read **before** the token's own expiry, and the order
        // matters: `mint` clamps a token's `expires_at` to `family_expires_at`, so
        // the two fire at the same instant and whichever is checked first is the
        // only reason a caller ever sees. The cap goes first because its answer is
        // the actionable one — "authenticate again", not "rotate again".
        if now >= record.family_expires_at {
            return Err(RefreshError::SessionExpired);
        }
        if now >= record.expires_at {
            return Err(RefreshError::Expired);
        }
        if record.rotated_to.is_some() && !tolerant {
            return Err(self.reused(record.family_id).await);
        }
        let (mut pair, successor) = self.mint(
            record.family_id,
            record.family_expires_at,
            &record.subject,
            record.tenant.as_deref(),
            record.device.as_deref(),
            now,
        )?;
        // `false` for a token that was live when read: another request presented it at the
        // same moment, which is a second use too.
        if record.rotated_to.is_none()
            && self
                .store
                .rotate(record.id, &successor)
                .await
                .map_err(RefreshError::Store)?
        {
            return Ok(pair);
        }
        let not_before = now
            .checked_sub(self.policy.retry_window)
            .unwrap_or(SystemTime::UNIX_EPOCH);
        if tolerant
            && self
                .store
                .replace_unused(record.id, &successor, not_before)
                .await
                .map_err(RefreshError::Store)?
        {
            pair.retried = true;
            return Ok(pair);
        }
        Err(self.reused(record.family_id).await)
    }

    /// A token presented after it was spent: the theft signal, answered by ending the
    /// session unless the policy turned that off.
    async fn reused(&self, family_id: Id) -> RefreshError {
        if !self.policy.rotation_mandatory {
            return RefreshError::Revoked;
        }
        match self.store.revoke_family(family_id).await {
            Ok(revoked) => RefreshError::ReuseDetected { family_id, revoked },
            Err(error) => RefreshError::Store(error),
        }
    }

    /// Log one session out. Idempotent: revoking an already-revoked family is a
    /// success that reports `0`.
    ///
    /// # Errors
    ///
    /// [`RefreshError::Store`] if the store fails.
    pub async fn revoke(&self, family_id: Id) -> Result<u64, RefreshError> {
        self.store
            .revoke_family(family_id)
            .await
            .map_err(RefreshError::Store)
    }

    /// Log a subject out everywhere. Idempotent, like [`revoke`](Self::revoke).
    ///
    /// # Errors
    ///
    /// [`RefreshError::Store`] if the store fails.
    pub async fn revoke_all(&self, subject: &str) -> Result<u64, RefreshError> {
        self.store
            .revoke_all_for_subject(subject)
            .await
            .map_err(RefreshError::Store)
    }

    /// A new secret and the record that recognises it. Nothing is stored here.
    fn mint(
        &self,
        family_id: Id,
        family_expires_at: SystemTime,
        subject: &str,
        tenant: Option<&str>,
        device: Option<&str>,
        now: SystemTime,
    ) -> Result<(IssuedPair, RefreshTokenRecord), RefreshError> {
        let id = random_id()?;
        let secret = random_secret()?;
        let expires_at = (now + self.policy.refresh_ttl).min(family_expires_at);
        let record = RefreshTokenRecord {
            id,
            family_id,
            token_hash: hex32(&crate::identity::token_digest(&secret)),
            subject: subject.to_owned(),
            tenant: tenant.map(ToOwned::to_owned),
            device: device.map(ToOwned::to_owned),
            issued_at: now,
            expires_at,
            family_expires_at,
            rotated_to: None,
            revoked: false,
        };
        let pair = IssuedPair {
            refresh_token: secret,
            refresh_id: id,
            family_id,
            refresh_expires_at: expires_at,
            access_expires_at: now + self.policy.access_ttl,
            subject: record.subject.clone(),
            tenant: record.tenant.clone(),
            retried: false,
        };
        Ok((pair, record))
    }
}

/// 256 bits of OS entropy, lowercase hex.
fn random_secret() -> Result<String, RefreshError> {
    let mut bytes = [0u8; SECRET_BYTES];
    getrandom::fill(&mut bytes).map_err(|_| RefreshError::Entropy)?;
    Ok(hex32(&bytes))
}

/// A random [`Id`]. Ids are opaque here, so they come from the same CSPRNG as
/// the secrets rather than from an injected generator.
fn random_id() -> Result<Id, RefreshError> {
    let mut bytes = [0u8; 16];
    getrandom::fill(&mut bytes).map_err(|_| RefreshError::Entropy)?;
    Ok(Id(bytes))
}

/// Lowercase hex of a 32-byte digest or secret.
fn hex32(bytes: &[u8; SECRET_BYTES]) -> String {
    let mut s = String::with_capacity(SECRET_BYTES * 2);
    for b in bytes {
        s.push(char::from_digit(u32::from(b >> 4), 16).expect("nibble is a hex digit"));
        s.push(char::from_digit(u32::from(b & 0x0f), 16).expect("nibble is a hex digit"));
    }
    s
}

#[cfg(test)]
mod tests {
    use super::*;
    use seiva_core::testing::{FixedClock, InMemoryRefreshTokenStore};

    /// A service on a clock fixed at a round moment, with the default policy
    /// unless the test needs otherwise.
    fn service(
        policy: RefreshPolicy,
    ) -> (
        RefreshTokens<InMemoryRefreshTokenStore, FixedClock>,
        InMemoryRefreshTokenStore,
        FixedClock,
    ) {
        let store = InMemoryRefreshTokenStore::new();
        let clock = FixedClock::at_unix_secs(1_700_000_000);
        let svc = RefreshTokens::new(store.clone(), clock.clone(), policy);
        (svc, store, clock)
    }

    #[tokio::test]
    async fn issue_hands_back_a_secret_the_store_never_sees() {
        let (svc, store, _clock) = service(RefreshPolicy::default());
        let pair = svc
            .issue("alice", Some("acme"), Some("laptop"))
            .await
            .unwrap();

        assert_eq!(pair.refresh_token.len(), 64, "256 bits as lowercase hex");
        assert_eq!(store.len(), 1);
        let record = store.records().pop().unwrap();
        assert_ne!(
            record.token_hash, pair.refresh_token,
            "the store must hold the digest, never the secret"
        );
        assert!(
            !store
                .records()
                .iter()
                .any(|r| r.token_hash == pair.refresh_token),
            "the plaintext secret must appear in no record"
        );
        assert_eq!(record.subject, "alice");
        assert_eq!(record.tenant.as_deref(), Some("acme"));
        assert_eq!(record.device.as_deref(), Some("laptop"));
        assert!(record.rotated_to.is_none() && !record.revoked);
    }

    #[tokio::test]
    async fn two_issues_never_hand_out_the_same_secret() {
        let (svc, _store, _clock) = service(RefreshPolicy::default());
        let a = svc.issue("alice", None, None).await.unwrap();
        let b = svc.issue("alice", None, None).await.unwrap();
        assert_ne!(a.refresh_token, b.refresh_token);
        assert_ne!(a.family_id, b.family_id, "each issue opens its own session");
    }

    #[tokio::test]
    async fn rotate_spends_the_token_and_keeps_the_family() {
        let (svc, store, _clock) = service(RefreshPolicy::default());
        let first = svc.issue("alice", Some("acme"), None).await.unwrap();
        let second = svc.rotate(&first.refresh_token).await.unwrap();

        assert_eq!(second.family_id, first.family_id, "same session");
        assert_ne!(second.refresh_token, first.refresh_token);
        assert_eq!(second.subject, "alice");
        assert_eq!(
            second.tenant.as_deref(),
            Some("acme"),
            "tenant carries over"
        );

        let records = store.records();
        let spent = records.iter().find(|r| r.id == first.refresh_id).unwrap();
        assert_eq!(
            spent.rotated_to,
            Some(second.refresh_id),
            "the spent token points at its successor"
        );
    }

    #[tokio::test]
    async fn an_unknown_token_is_refused_and_changes_nothing() {
        let (svc, store, _clock) = service(RefreshPolicy::default());
        svc.issue("alice", None, None).await.unwrap();
        let before = store.records();

        let err = svc.rotate(&"0".repeat(64)).await.unwrap_err();
        assert!(matches!(err, RefreshError::NotFound), "got {err:?}");
        assert_eq!(store.records(), before, "no state changed");
    }

    #[tokio::test]
    async fn presenting_a_spent_token_revokes_the_whole_family() {
        let (svc, store, _clock) = service(RefreshPolicy::default());
        let first = svc.issue("alice", None, None).await.unwrap();
        let second = svc.rotate(&first.refresh_token).await.unwrap();

        // The thief presents the token the legitimate client already spent.
        let err = svc.rotate(&first.refresh_token).await.unwrap_err();
        match err {
            RefreshError::ReuseDetected { family_id, revoked } => {
                assert_eq!(family_id, first.family_id);
                assert_eq!(revoked, 2, "both the spent token and its successor");
            }
            other => panic!("expected reuse detection, got {other:?}"),
        }
        assert!(
            store.records().iter().all(|r| r.revoked),
            "the whole session is down"
        );

        // And the victim's live successor is dead too — that is the point.
        let err = svc.rotate(&second.refresh_token).await.unwrap_err();
        assert!(matches!(err, RefreshError::Revoked), "got {err:?}");
    }

    #[tokio::test]
    async fn an_expired_token_is_refused_without_taking_the_family_down() {
        let policy = RefreshPolicy {
            refresh_ttl: Duration::from_secs(60),
            ..RefreshPolicy::default()
        };
        let (svc, store, clock) = service(policy);
        let first = svc.issue("alice", None, None).await.unwrap();

        clock.advance(Duration::from_secs(61));
        let err = svc.rotate(&first.refresh_token).await.unwrap_err();
        assert!(matches!(err, RefreshError::Expired), "got {err:?}");
        assert!(
            store.records().iter().all(|r| !r.revoked),
            "expiry is not theft: nothing is revoked"
        );
    }

    #[tokio::test]
    async fn the_session_cap_stops_an_endlessly_rotated_credential() {
        let policy = RefreshPolicy {
            refresh_ttl: Duration::from_secs(3600),
            session_lifetime: Duration::from_secs(100),
            ..RefreshPolicy::default()
        };
        let (svc, _store, clock) = service(policy);
        let first = svc.issue("alice", None, None).await.unwrap();

        assert_eq!(
            first.refresh_expires_at,
            clock.now() + Duration::from_secs(100),
            "the refresh TTL is clamped to the session cap, never past it"
        );

        clock.advance(Duration::from_secs(50));
        let second = svc.rotate(&first.refresh_token).await.unwrap();
        clock.advance(Duration::from_secs(51));
        let err = svc.rotate(&second.refresh_token).await.unwrap_err();
        assert!(
            matches!(err, RefreshError::SessionExpired),
            "past the cap the reason must be the session, not the token: got {err:?}"
        );
    }

    #[tokio::test]
    async fn revoking_is_idempotent() {
        let (svc, _store, _clock) = service(RefreshPolicy::default());
        let pair = svc.issue("alice", None, None).await.unwrap();

        assert_eq!(svc.revoke(pair.family_id).await.unwrap(), 1);
        assert_eq!(
            svc.revoke(pair.family_id).await.unwrap(),
            0,
            "a second logout is a success that changes nothing"
        );
        let err = svc.rotate(&pair.refresh_token).await.unwrap_err();
        assert!(matches!(err, RefreshError::Revoked), "got {err:?}");
    }

    #[tokio::test]
    async fn revoke_all_kills_every_session_of_one_subject_only() {
        let (svc, _store, _clock) = service(RefreshPolicy::default());
        let phone = svc.issue("alice", None, Some("phone")).await.unwrap();
        let laptop = svc.issue("alice", None, Some("laptop")).await.unwrap();
        let other = svc.issue("bob", None, None).await.unwrap();

        assert_eq!(svc.revoke_all("alice").await.unwrap(), 2);
        for token in [&phone.refresh_token, &laptop.refresh_token] {
            assert!(matches!(
                svc.rotate(token).await.unwrap_err(),
                RefreshError::Revoked
            ));
        }
        svc.rotate(&other.refresh_token)
            .await
            .expect("bob's session is untouched");
    }

    #[tokio::test]
    async fn without_mandatory_rotation_reuse_is_only_refused() {
        let policy = RefreshPolicy {
            rotation_mandatory: false,
            ..RefreshPolicy::default()
        };
        let (svc, store, _clock) = service(policy);
        let first = svc.issue("alice", None, None).await.unwrap();
        let second = svc.rotate(&first.refresh_token).await.unwrap();

        let err = svc.rotate(&first.refresh_token).await.unwrap_err();
        assert!(
            matches!(err, RefreshError::Revoked),
            "the theft signal is off, so this is a plain refusal: got {err:?}"
        );
        assert!(
            store.records().iter().all(|r| !r.revoked),
            "nothing was revoked"
        );
        svc.rotate(&second.refresh_token)
            .await
            .expect("the live successor still works");
    }

    #[tokio::test]
    async fn a_revoked_token_is_refused_before_its_expiry_is_even_read() {
        // Revocation must win over expiry: a token revoked *and* expired reports
        // the revocation, so an audit trail says "logged out", not "timed out".
        let policy = RefreshPolicy {
            refresh_ttl: Duration::from_secs(60),
            ..RefreshPolicy::default()
        };
        let (svc, _store, clock) = service(policy);
        let pair = svc.issue("alice", None, None).await.unwrap();
        svc.revoke(pair.family_id).await.unwrap();
        clock.advance(Duration::from_secs(61));

        let err = svc.rotate(&pair.refresh_token).await.unwrap_err();
        assert!(matches!(err, RefreshError::Revoked), "got {err:?}");
    }

    fn tolerant() -> RefreshPolicy {
        RefreshPolicy {
            retry_window: Duration::from_secs(10),
            ..RefreshPolicy::default()
        }
    }

    #[tokio::test]
    async fn a_lost_response_can_be_retried_and_the_family_keeps_one_live_token() {
        let (svc, store, clock) = service(tolerant());
        let first = svc.issue("ana", Some("acme"), None).await.unwrap();
        let lost = svc.rotate(&first.refresh_token).await.unwrap();
        assert!(!lost.retried);
        clock.advance(Duration::from_secs(4));
        let again = svc.rotate(&first.refresh_token).await.unwrap();
        assert!(again.retried, "the caller is told, so it can audit it");
        let live = |r: &&RefreshTokenRecord| r.rotated_to.is_none() && !r.revoked;
        let records = store.records();
        let live: Vec<_> = records.iter().filter(live).map(|r| r.id).collect();
        assert_eq!(live, [again.refresh_id]);

        // The session goes on from the one that arrived.
        let next = svc.rotate(&again.refresh_token).await.unwrap();
        assert!(!next.retried);
    }

    #[tokio::test]
    async fn a_replaced_successor_that_somebody_holds_ends_the_session() {
        let (svc, store, _clock) = service(tolerant());
        let first = svc.issue("ana", None, None).await.unwrap();
        let owner = svc.rotate(&first.refresh_token).await.unwrap();
        // The thief retries the spent token, and gets a live one.
        let thief = svc.rotate(&first.refresh_token).await.unwrap();
        let refused = svc.rotate(&owner.refresh_token).await.unwrap_err();
        assert!(
            matches!(refused, RefreshError::ReuseDetected { .. }),
            "got {refused:?}"
        );
        assert!(store.records().iter().all(|r| r.revoked));
        let refused = svc.rotate(&thief.refresh_token).await.unwrap_err();
        assert!(matches!(refused, RefreshError::Revoked), "got {refused:?}");
    }

    #[tokio::test]
    async fn the_retry_window_does_not_move_with_the_retries() {
        let (svc, _store, clock) = service(tolerant());
        let first = svc.issue("ana", None, None).await.unwrap();
        svc.rotate(&first.refresh_token).await.unwrap();
        for _ in 0..2 {
            clock.advance(Duration::from_secs(5));
            assert!(svc.rotate(&first.refresh_token).await.unwrap().retried);
        }
        clock.advance(Duration::from_secs(1));
        let refused = svc.rotate(&first.refresh_token).await.unwrap_err();
        assert!(
            matches!(refused, RefreshError::ReuseDetected { .. }),
            "11 s after the rotation, whatever came between: got {refused:?}"
        );
    }

    #[tokio::test]
    async fn once_the_successor_was_used_a_retry_is_theft_inside_the_window_too() {
        let (svc, store, _clock) = service(tolerant());
        let first = svc.issue("ana", None, None).await.unwrap();
        let second = svc.rotate(&first.refresh_token).await.unwrap();
        svc.rotate(&second.refresh_token).await.unwrap();
        let refused = svc.rotate(&first.refresh_token).await.unwrap_err();
        assert!(
            matches!(refused, RefreshError::ReuseDetected { .. }),
            "got {refused:?}"
        );
        assert!(store.records().iter().all(|r| r.revoked));
    }

    #[tokio::test]
    async fn a_retry_never_brings_a_revoked_session_back() {
        let (svc, _store, _clock) = service(tolerant());
        let first = svc.issue("ana", None, None).await.unwrap();
        svc.rotate(&first.refresh_token).await.unwrap();
        svc.revoke(first.family_id).await.unwrap();
        let refused = svc.rotate(&first.refresh_token).await.unwrap_err();
        assert!(matches!(refused, RefreshError::Revoked), "got {refused:?}");
    }

    #[tokio::test]
    async fn a_store_that_cannot_replace_treats_the_retry_as_theft() {
        let (svc, store, clock) = service(RefreshPolicy::default());
        let first = svc.issue("ana", None, None).await.unwrap();
        let seen = store.records().pop().unwrap();
        let old = RefreshTokens::new(Racing(store, seen), clock, tolerant());
        old.rotate(&first.refresh_token).await.unwrap();
        let refused = old.rotate(&first.refresh_token).await.unwrap_err();
        assert!(
            matches!(refused, RefreshError::ReuseDetected { .. }),
            "got {refused:?}"
        );
    }

    /// A store in which every reader has already seen the token live: what two
    /// requests presenting it at the same moment look like from the inside.
    struct Racing(InMemoryRefreshTokenStore, RefreshTokenRecord);

    #[async_trait::async_trait]
    impl RefreshTokenStore for Racing {
        async fn insert(&self, record: &RefreshTokenRecord) -> seiva_core::ports::PortResult<()> {
            self.0.insert(record).await
        }
        async fn find_by_hash(
            &self,
            _: &str,
        ) -> seiva_core::ports::PortResult<Option<RefreshTokenRecord>> {
            Ok(Some(self.1.clone()))
        }
        async fn rotate(
            &self,
            id: Id,
            successor: &RefreshTokenRecord,
        ) -> seiva_core::ports::PortResult<bool> {
            self.0.rotate(id, successor).await
        }
        async fn revoke_family(&self, family_id: Id) -> seiva_core::ports::PortResult<u64> {
            self.0.revoke_family(family_id).await
        }
        async fn revoke_all_for_subject(
            &self,
            subject: &str,
        ) -> seiva_core::ports::PortResult<u64> {
            self.0.revoke_all_for_subject(subject).await
        }
    }

    #[tokio::test]
    async fn the_same_live_token_presented_twice_at_once_is_theft_too() {
        let (svc, store, clock) = service(RefreshPolicy::default());
        let first = svc.issue("alice", None, None).await.unwrap();
        let seen = store.records().pop().unwrap();
        let racing =
            RefreshTokens::new(Racing(store.clone(), seen), clock, RefreshPolicy::default());
        racing.rotate(&first.refresh_token).await.unwrap();
        let second = racing.rotate(&first.refresh_token).await.unwrap_err();
        assert!(
            matches!(second, RefreshError::ReuseDetected { revoked: 2, .. }),
            "got {second:?}"
        );
        assert_eq!(store.len(), 2, "the loser stored no successor");
        assert!(store.records().iter().all(|r| r.revoked));
    }
}
