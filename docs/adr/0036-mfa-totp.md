# ADR 0036 — `seiva-auth-mfa`: TOTP second factor with backup codes and step-up

- Status: Accepted (2026-12-16; built in part — see "Implementation status")
- Date: 2026-11-23
- Deciders: NgolaCloud
- Follows: ADR 0006 (identity and authentication), ADR 0015 (distributed rate limit), ADR 0017 (pluggable password hashing)

## Context

Seiva authenticates a caller with **one** factor: a verified JWT (ADR 0006) or a
password through the reference `authenticate_password` flow (ADR 0017). A single
factor means a leaked or phished password is a full account takeover — the control
every enterprise buyer, and every compliance regime, asks for first is a **second
factor**. The driver, delonix-meet, hand-builds TOTP enrolment and verification;
it is pure horizontal mechanism (RFC 6238 is the same for any product) and belongs
in the framework.

TOTP (a time-based one-time password, the thing an authenticator app shows) is the
right first second-factor: no SMS cost or SIM-swap exposure, no hardware
dependency, works offline, and interoperates with every authenticator app via a
single `otpauth://` provisioning URI. But it carries sharp edges a framework must
get right once, not leave each team to rediscover.

The forces:

- **The shared secret is a credential.** The TOTP secret is as sensitive as a
  password — anyone holding it can mint valid codes forever. It must be
  **encrypted at rest**, never logged, and never returned after enrolment.
- **Clock skew is real, replay is the threat.** A verifier must accept a small
  window of adjacent time-steps (phones drift), but a code is only one-time: the
  **same** code must not be accepted twice (an attacker shoulder-surfing a code
  has ~30 s otherwise). The last accepted counter must be remembered.
- **Codes are guessable at scale.** Six digits is a one-in-a-million guess; without
  a throttle an attacker simply tries. MFA verification must sit behind the same
  rate limit as login (ADR 0015).
- **Losing the phone must not lock the account.** Enrolment must mint **backup /
  recovery codes** — one-time, hashed at rest like passwords (ADR 0017) — so a lost
  device is a recovery, not a support ticket into account deletion.
- **Some actions deserve a fresh challenge.** Holding a session is not consent to
  delete the org. **Step-up** re-challenges the second factor for a sensitive
  action even inside a live session.

## Decision

Add a new workspace member **`seiva-auth-mfa`** — data-layer-free, transport-free,
composing with `seiva-identity` and `seiva-auth`.

- **Enrolment** — `begin_enrolment(subject)` draws a random TOTP secret (≥ 160
  bits, `OsRng`) and returns the one-time **provisioning URI**
  (`otpauth://totp/{issuer}:{account}?secret=...&issuer=...`) for the app to show
  as a QR. `confirm_enrolment(code)` requires one valid code before the factor is
  armed (proving the secret was stored correctly), then persists the secret
  **encrypted**.
- **Verification** — `verify(subject, code, now)` computes the RFC 6238 HMAC over
  the current time-step and an allowlist of ±N adjacent steps (`skew_window`,
  default ±1), and **rejects any step at or below the last accepted counter**
  (anti-replay). A match advances the stored counter.
- **`MfaSecretStore`** / **`BackupCodeStore`** (ports) — hold the encrypted secret,
  the last-accepted counter, and the hashed backup codes. `seiva-testing` doubles
  them; a DORM-backed adapter lives behind the `dorm` feature.
- **Backup codes** — `issue_backup_codes(n)` returns `n` high-entropy codes **once**
  and stores only their hashes (via `seiva-auth`'s `PasswordHashers`, reusing ADR
  0017). `redeem_backup_code(code)` is one-time: a redeemed code is marked spent.
- **Step-up** — a `StepUpChallenge { subject, action, expires_at }` the product
  mints before a sensitive facade method; `verify_step_up` consumes it with a fresh
  TOTP or backup code, returning a short-lived proof the route checks.
- **`MfaPolicy`** — per-org: which routes/actions require MFA, whether it is
  mandatory org-wide, the skew window, and the step-up TTL. *Which* actions are
  sensitive is the product's policy; the mechanism is the framework's.

Verification is cheap HMAC; the throttle is `seiva-http`'s rate limiter keyed on
subject (ADR 0015). The crate links no runtime and is zero-cost when unused.

## Alternatives considered

- **SMS / email one-time codes.** Rejected as the first factor: SMS carries SIM-swap
  and interception risk and a per-message cost; email is as weak as the email
  account. TOTP is offline, free, and phishing-resistant to bulk replay. (A later
  channel can implement the same port.)
- **No anti-replay, accept any code in the window.** Rejected: a code glimpsed over
  a shoulder stays valid for the whole step. Remembering the last accepted counter
  is what makes a one-time password actually one-time.
- **Store the TOTP secret in plaintext.** Rejected: a database leak would let an
  attacker mint valid codes indefinitely — the secret is a credential and is
  encrypted at rest, like the password hashes beside it.
- **No backup codes (re-enrol on device loss).** Rejected: a lost phone would mean
  an identity-proofing support flow or account loss. Hashed one-time recovery codes
  are the standard, self-service escape hatch.
- **Put TOTP inside `seiva-identity`.** Rejected: MFA is a distinct, optional
  capability with its own stores and dependencies (HMAC, QR). A separate crate
  keeps `seiva-identity` lean and lets MFA evolve independently, mirroring how
  realtime (ADR 0031) split from `seiva-http`.

## Consequences

- **Performance.** Verification is a handful of **HMAC** computations over a tiny
  step window — microseconds, no I/O beyond one store read. The crate links no
  runtime and is zero-cost for a service that does not enrol MFA.
- **Security.** The TOTP secret is **encrypted at rest** and never returned after
  enrolment; **anti-replay** (skew window + last-accepted counter) makes each code
  truly one-time; verification sits behind the **rate limit** (ADR 0015) so codes
  cannot be brute-forced; backup codes are **hashed, one-time** (ADR 0017); and
  **step-up** re-proves the factor for sensitive actions inside a live session —
  defence in depth, fail-closed.
- **Resilience.** **Recovery codes** mean a lost device is self-service, not an
  account-loss incident; the secret/counter/backup stores are **ports**, so a
  single process and a multi-pod deployment share one logic with different adapters;
  a confirm-before-arm enrolment prevents locking a user out with a mis-stored
  secret.
- delonix-meet deletes its hand-rolled TOTP code and keeps only its policy — which
  actions demand MFA, whether its orgs mandate it — as configuration.
- The crate is the first in an identity-factor family: the passkey/WebAuthn factor
  (ADR 0037) composes with it (TOTP is the fallback when a passkey is unavailable),
  behind the same `Principal` and step-up seam.

## Implementation status (measured 2026-12-16, replacing the 2026-12-15 entry)

**The TOTP core, the anti-replay, the sealed secret, the recovery codes and
step-up and the verification throttle are built; the endpoints and a durable
adapter are not.**
The crate `crates/seiva-auth-mfa` is a workspace member with fifty tests.
The 2026-12-15 entry said nothing was built, and it was right at the time.

Measured again before writing, both ways: `MfaPolicy`, `MfaSecretStore`,
`BackupCodeStore`, `verify_step_up` and `skew_window` returned **zero**. The seven
files matching `totp` are all `seiva-kms` example strings — `identity.totp` as the
*purpose* of an `Aad` — written in anticipation of this ADR and implementing none
of it. That purpose is now the one `KeyRingSealer` uses.

### Built

- **RFC 6238, checked against the published vectors.** Appendix B for SHA-1,
  SHA-256 and the eight-digit variant. Nothing cryptographic is written here:
  `hmac`, `sha1`/`sha2`, `data-encoding`, `subtle`, `getrandom`.
- **Anti-replay in two independent places** — the verifier skips any counter at
  or below the last accepted one, and `advance_counter` is a conditional update
  that refuses to move backwards or sideways. Each has a test aimed at it alone,
  because removing either one **left every end-to-end test passing**; that is
  what defence in depth does to a test suite, and it is why the two tests exist.
- **A skew window that widens what is accepted, not what may be replayed.** A
  ±2-step window does not re-open two codes already superseded, and the window is
  capped at ten steps.
- **The secret sealed, with the real sealer behind the `kms` feature** —
  `seiva-kms`'s key ring bound to `(organisation, "identity.totp", subject)`, so a
  blob cannot be moved between rows or tenants. Without the feature the only
  sealer is `NotSealed`, and nothing in the crate pretends otherwise.
- **Confirm before arm.** `begin_enrolment` stores nothing; the code that confirms
  the enrolment spends its own counter, so it cannot then be replayed as a login.
  Re-enrolling is refused rather than silently replacing a working factor.
- **One-time recovery codes** from a Crockford-style alphabet with no `i`, `l`,
  `o`, `u`, `0` or `1`, hashed at rest through the `CodeHasher` seam, accepted
  however the user types them (hyphens and case normalised), and kept after being
  spent — a second attempt on a spent code is the signal that a list leaked.
- **Step-up bound to its action.** A proof minted for `avatar.change` does not
  authorise `organisation.delete`, and stops authorising anything when it lapses.
- **Three public answers.** A client is never told whether a subject is enrolled,
  whether a code was malformed or merely wrong, or whether a recovery code was
  unknown or already spent.
- **The verification throttle (2026-12-17)**, which this ADR named as the next
  slice and said plainly why: "a deployment that composed this as-is would be
  brute-forceable". `crates/seiva-auth-mfa/src/throttle.rs` spends a per-subject
  budget through ADR 0015's `RateLimitStore`, so a cluster keeps one budget and
  not one per replica, and sixteen tests in
  `crates/seiva-auth-mfa/tests/verification_throttle.rs` hold it.

  Five properties, each the answer to a way this goes wrong quietly:
  - **A correct code is refused once the budget is gone.** The test asserts on the
    *right* code, not on a wrong one: a limiter that only refuses wrong codes
    stops nothing, because a guessing run is made of wrong codes until the last
    one.
  - **The budget is spent before the secret store is read**, which is only
    observable from the store's side, so the store counts its reads and the test
    asserts the refused attempt never reached it. A throttle placed after the read
    lets an attacker hammer the database for free and — worse — makes the *order*
    of refusals report whether a subject is enrolled.
  - **An unenrolled subject is throttled too**, for the same reason: otherwise
    "mallory" answers for ever while "ana" starts refusing, and the difference is
    the answer to "does this account exist here?".
  - **TOTP and recovery codes have separate budgets, keyed apart**
    (`mfa:v1:totp:<subject>`, `mfa:v1:recovery:<subject>`). A recovery code does
    not expire, so it is worth more patience and gets a longer window; and a user
    locked out of their authenticator must still be able to reach for a recovery
    code, which one shared bucket would deny.
  - **An unreachable limiter fails closed by default**, inverting
    `RateLimitStore`'s own documented default — which fails *open* because rate
    limiting is abuse-dampening, and which names auth/OTP as the exception. Failing
    open is available and has to be written: `OnStoreError::FailOpen`.

  Two things the measurement decided, both visible in the API rather than in a
  comment:
  - **The composition states whether it is throttled.** `Mfa::new` is deprecated
    for one minor version in favour of `Mfa::throttled` and `Mfa::unthrottled`,
    because the brute-forceable composition was the *default* one and a default is
    invisible in review. The unthrottled factor is still legitimate — behind a
    gateway that already counts — and now says so on the line that builds it.
  - **The limiter is a type parameter, not an `Arc<dyn …>`.** Every other
    collaborator of `Mfa` already is one, the call is not virtual, and a factor
    built from concrete parts keeps the auto traits its parts have: boxing it would
    have cost `Mfa` `UnwindSafe` for every user, which `cargo semver-checks` reports
    as a major break. `seiva-ports` gained `impl RateLimitStore for Arc<T>` so a
    composition root that *wants* a trait object still passes one.

  Fourteen probes were run against the slice and thirteen kill at least two tests.
  The fourteenth cannot: `RateLimitDecision` is a foreign `#[non_exhaustive]` enum
  with two variants, so the mandatory `_` arm is unreachable and no downstream test
  can construct a third decision to reach it. It leans towards refusing, and that
  is recorded here rather than covered by a test that would only look like one.

### Not built

- **No endpoints.** Nothing serves enrolment, verification or step-up over HTTP,
  and no `seiva-http` extractor checks a `StepUpProof` on a route.
- **The rate limit is not wired in.** *(Closed 2026-12-17; see Built above.)*
  What remains is narrower and named: there is **no backend** — the only limiter
  in the tree is the in-memory double, so the *distributed* guarantee is still
  ADR 0015's Redis adapter and not this crate's; a **successful** verification
  spends an attempt like a failed one, because the port is increment-and-expire
  with no refund verb and giving it one is a port change; and nothing **locks an
  account out** or tells an operator that a subject is being guessed at — the
  budget refuses, it does not alert.
- **No durable adapter.** The only stores are the in-memory doubles behind the
  `testing` feature.
- **No admin surface.** Nothing lists who is enrolled, how many codes they have
  left, or lets an operator disarm a factor for a locked-out user.
- **No WebAuthn interplay.** ADR 0037's passkey factor is meant to compose with
  this as the fallback; `seiva-auth-webauthn` exists but the two do not meet.
- **No mandatory-MFA enforcement.** `MfaPolicy::is_mandatory` is readable and
  nothing reads it: no route refuses a caller who has not enrolled.

The status is **Accepted (2026-12-16; built in part — see "Implementation
status")**.
