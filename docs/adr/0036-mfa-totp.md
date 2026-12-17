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

**The TOTP core, the anti-replay, the sealed secret, the recovery codes, step-up
and the guess budget are built; the endpoints and a durable adapter are not.**
The crate `crates/seiva-auth-mfa` is a workspace member with ninety-two tests.
The 2026-12-15 entry said nothing was built, and it was right at the time; the
first entry of 2026-12-16 said the rate limit was missing, and that was right
until the slice below.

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
- **Four public answers.** A client is never told whether a subject is enrolled,
  whether a code was malformed or merely wrong, or whether a recovery code was
  unknown or already spent. `too_many_attempts` is answered plainly, because the
  budget is spent before the secret is read, so an unenrolled subject reaches it
  on exactly the same attempt and learns nothing from the answer.
- **The guess budget, in front of all four code-accepting entry points.** It
  lives in this crate, over ADR 0015's port, rather than as a `seiva-http`
  middleware: the Decision says verification sits behind the limiter *keyed on
  subject*, and a middleware keys on the client. One attacker spread over a
  thousand addresses would pass a per-client middleware untouched, and any caller
  that is not an HTTP request would miss it altogether.
  `Mfa::with_throttle` puts ADR 0015's `RateLimitStore` ahead of
  `confirm_enrolment`, `verify`, `verify_step_up` and `redeem_backup_code`, with
  **a separate budget per purpose**: draining the sign-in counter leaves the
  recovery codes usable, which is the lockout a single shared counter creates —
  pound the TOTP endpoint until the shared budget is spent and the owner's
  legitimate recovery code is refused along with the attacker's guesses. Keyed
  `mfa:{namespace}:{purpose}:{subject}`, the namespace supplied by the
  composition root because `Mfa` carries no scope; the subject goes last so one
  containing a colon cannot be made to collide. The check runs **before** the
  secret lookup, so an enrolled and an unenrolled subject are refused after the
  same work and with the same words. A limiter that cannot be reached **fails
  closed** — the port's own documentation names auth and OTP as the case for it,
  and a verification nobody could throttle does not happen. It counts attempts
  rather than failures, because the port offers no peek and no refund; the
  defaults (ten per five minutes for codes, five per hour for recovery) are
  therefore sized for a human who mistypes, and still put a full six-digit sweep
  about a year away.
- **The composition states its own choice (2026-12-17).** `Mfa::throttled` and
  `Mfa::unthrottled` are the two ways to assemble the factor, and `Mfa::new` is
  deprecated for one minor version in favour of them. The throttle is still not
  *mandatory* — that is a breaking change and the owner's call, below — but the
  brute-forceable composition is no longer the **default**, and that distinction
  is what a reviewer can act on: `with_throttle`'s own documentation had to ask
  the reader to "treat it as required", and a request is invisible in a diff
  while a word on the constructor is not. `throttled` is proved to arm exactly
  what the builder arms, including the namespace, so the second way of attaching
  a limiter cannot drift from the first; `unthrottled` is proved to count nothing;
  and the deprecated spelling is exercised on purpose, because a promise nothing
  exercises is a promise that breaks quietly — and because silently *arming* a
  throttle there would change behaviour under a message that mentions only a
  rename.

- **The operator's side (2026-12-17).** A second factor creates a new way to lose
  an account, and the person who can take the factor off is an attacker's
  shortest path: the attack is performed by the support desk, on request. So
  `crates/seiva-auth-mfa/src/admin.rs` exists to make that path narrow and
  recorded rather than convenient.
  - **`Mfa::factor_status`** answers the question a support desk actually calls
    about — is there a factor, since when, how many recovery codes are left and
    how many were issued — and carries no sealed secret, no replay counter and no
    code hash. A screen that can show them is a screen that can leak them, and
    none of the three answers the question. A subject with no factor gets an
    *answer*, not a refusal: a refusal reads as a broken admin tool and sends the
    operator hunting a bug instead of reading "not enrolled".
  - **`Mfa::disarm_as` needs a `StepUpProof`, not a logged-in operator.** The
    proof must name the `mfa.disarm` action, still be inside its window, and have
    the **actor** as its subject. The case that matters: an operator holding the
    *victim's* proof cannot disarm them with it — otherwise the proof is a bearer
    token for whoever holds it. `actor == subject` passes, because the owner
    stepping up to remove their own factor is the same person proving the same
    thing, and refusing it would push every new phone through the support desk.
    There is no way to mint a proof except by presenting a live code, so an
    operator with no second factor of their own cannot disarm anyone — deliberate,
    and the reason a deployment must enrol its support desk first.
  - **Every disarm returns a `DisarmRecord`, including one that changed nothing.**
    A disarm of a subject who was never enrolled says `was_enrolled: false`: an
    operator told "done" for an account that does not have the factor stops
    looking for the account that does. The record is *returned* rather than
    written, because this crate has no audit sink and inventing one would put a
    second audit trail beside ADR 0019's. A blank or whitespace reason is refused
    — an entry that says who and when but not why is one nobody can act on — and
    the record counts the unspent recovery codes it cleared, because a disarm that
    left them behind leaves a second door open on an account whose owner was told
    the factor is off.
  - **The directory is a port of its own and has no unbounded page.**
    `EnrolmentDirectory` is separate from `MfaSecretStore` for the reason ADR
    0034's dead-letter queue is separate from the job queue: a backend that stores
    secrets is not obliged to enumerate them. It pages by **cursor** (the last
    subject of the previous page), not by offset, because an offset shows the same
    person twice the moment anybody enrols above them; `count` is capped at 200
    and asking for none gives 50, not everything.

  Fourteen probes, all fourteen killing at least two tests. Two needed the
  fixtures strengthened first: checking the proof against the subject instead of
  the actor killed nothing until a test minted a *third* party's proof, and the
  page cap killed nothing while the fixture held five subjects — five is five
  whether or not anything clamps, so the directory in that test now holds more
  than the cap.

- **Mandatory enrolment, read at last (2026-12-17).** `MfaPolicy::mandatory` was
  readable and unread, which is the worst state for a policy flag: an operator who
  set it believed the organisation was protected, and the only thing that had
  changed was a boolean in a struct. `Mfa::admit(subject, action)` reads it.
  - **The trap it is built around:** a mandatory policy that also blocks enrolment
    is a policy nobody can satisfy. The naive gate — "mandatory, and this subject
    has no factor, so refuse" — locks every existing user out of the one flow that
    would let them comply, on the day the flag goes on. So the gate is told *what*
    is being attempted, and `ENROLMENT_ACTIONS` stays open to a subject with no
    factor. **Signing out is on that list**: a user who can neither comply nor
    leave has a session that is a trap.
  - **The allowlist matches exactly, never by prefix.** A prefix rule turns an
    allowlist into a wildcard that grows by accident —
    `mfa.enrol.begin.export_secret` would walk through it — so the near misses are
    tested, and the list's own length is asserted: widening what an unenrolled
    caller may do belongs in this ADR, not in a patch.
  - **The decision follows the store, not a cache.** A factor an operator takes
    off at ten o'clock stops admitting its owner on the next request, and the
    owner can enrol again rather than being stranded. `Admission` is
    `#[must_use]`, because a decision a caller drops is a gate that is not a gate.
  - **`mfa_enrolment_required` is its own answer**, not `invalid_code`: a client
    that reads "enrol first" as a login failure shows the user an error a login
    can never fix, and the user retypes their password for ever.

  Ten probes, all ten killing between two and five tests.

- **The seam the passkey factor crosses (2026-12-17).** ADR 0037's factor and this
  one could not meet, and not by oversight: `seiva-auth-webauthn` is **outside the
  workspace** (`webauthn-rs` asks Rust 1.89, above the workspace MSRV, and is
  MPL-2.0), so this crate cannot depend on it. The dependency can only run the
  other way — passkeys → here — which means the vocabulary has to live here, in
  `factor.rs`, and the far side implements it.
  - **`StepUpProof` now says which factor minted it.** `FactorKind::{Totp,
    Passkey}`, read back by `StepUpProof::factor`. A six-digit code read off a
    screen and a key bound to an origin are not the same assurance, and a proof
    that cannot tell them apart makes the audit line for a phished code identical
    to the one for a hardware key. `is_phishing_resistant` names the difference so
    a route may hold a code to a lower ceiling than a passkey.
  - **`StepUpChallenge::satisfied_by(verified, now)`** turns a finished ceremony
    into the same proof a code would have produced. It checks three things and not
    the ceremony, which is the far side's business: the challenge has not lapsed;
    the factor names **this** challenge's subject; and the user was *verified*, not
    merely present. The subject check is the whole point — a correctly signed
    assertion for somebody else would otherwise satisfy this subject's challenge.
    Expiry is read **first**, as `verify_step_up` reads it, so a stale challenge
    does not become a way to ask whether a given subject's key would have matched.
  - **There is no `VerifiedElsewhere::totp`.** A TOTP step-up goes through
    `verify_step_up`, which spends the step-up budget and checks a code; a
    constructor for `Totp` on the external path would be a way to mint that proof
    with neither. The type offers one constructor, `passkey`.
  - **`Mfa::admit_across`** answers the mandatory-policy question across factors.
    Without it, the day an organisation turns the flag on, every passkey user is
    sent to enrol a weaker factor they do not need, because `admit` reads this
    crate's store and finds nothing. This crate's own factor is read first — its
    store is already open — and the walk stops at the first armed factor.
  - **A directory that is down is not a directory that said no.** The error is
    returned. Folding it into `EnrolmentRequired` would mean the hour a passkey
    store is unreachable is the hour every passkey user in the organisation is told
    to enrol a TOTP factor: an outage turning itself into a fleet-wide downgrade,
    which is the opposite of what the policy is for. A down directory also cannot
    break the enrolment actions, which are answered before anything is asked.

  Thirteen probes, all thirteen killing between one and five tests.

### Not built

- **No endpoints.** Nothing serves enrolment, verification or step-up over HTTP,
  and no `seiva-http` extractor checks a `StepUpProof` on a route.
- **The throttle is optional, not required.** `Mfa::unthrottled` still assembles
  a factor with no limiter at all, and a test is pinned on that fact so nobody
  composes it by accident. It cannot become an argument to a single constructor
  without a breaking change, the crate being published at `0.4.0`; what 2026-12-17
  changed is that the choice is now *named* rather than defaulted into.
  **Whether to make it mandatory is the owner's call** — doing so means removing
  `unthrottled`, the `semver-breaking` label and a major bump.
- **No durable adapter.** The only stores are the in-memory doubles behind the
  `testing` feature.
- **No admin surface over HTTP, and no console resource.** The mechanism is built
  (see above); nothing serves it. An `AdminResource` names routes and a facade,
  which this crate deliberately has neither of, so the registration belongs with
  the endpoints slice. Two narrower gaps go with it: `Mfa::disarm` still exists as
  the **unrecorded** path, for a flow with its own record such as closing an
  account — removing it is a breaking change and **the owner's call**; and nothing
  here **authorises**, so whatever route exposes the status or the disarm still
  has to decide that the caller may act on this subject, in this tenant, which
  `Mfa` cannot know because it carries no scope.
- **The passkey side of the seam is not written.** The vocabulary is here (see
  above) and nothing in `seiva-auth-webauthn` implements it yet: that crate does
  not depend on this one, so no `EnrolledFactor` speaks for a passkey directory and
  nothing turns an `Authenticated` into a `VerifiedElsewhere`. Until it does, a
  product composing both factors writes those few lines itself. Two things go with
  that slice and are measured by nothing here: the **subject types differ** —
  `Passkeys` keys on `Uuid`, this crate on `&str` — so the impl has to parse, and a
  subject that is not a UUID must be an error rather than a quiet "not enrolled";
  and adding the dependency changes that crate's **own lockfile**, which its
  `auth-webauthn` CI job builds with `--locked`.
- **No mandatory-MFA enforcement over HTTP.** The decision is built (see above);
  no route asks for it, because there are no routes. Two narrower gaps: there is
  **no rollout window** — a policy turned on is on for everyone at once, where a
  real deployment usually wants a deadline, and whether `MfaPolicy` grows one is
  **the owner's call**; and the gate is told the action by its caller, so a route
  that forgets to ask is simply not gated. Making that impossible needs the
  extractor, which is the endpoints slice.

The status is **Accepted (2026-12-16; built in part — see "Implementation
status")**.
