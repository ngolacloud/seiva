# ADR 0037 — `seiva-auth-webauthn`: passkeys / FIDO2 via `webauthn-rs`

- Status: Accepted (2026-12-11; what is built and what comes later: see "Implementation status")
- Date: 2026-11-23
- Deciders: NgolaCloud
- Follows: ADR 0006 (identity and authentication), ADR 0036 (MFA / TOTP)

## Context

TOTP (ADR 0036) raises the bar, but it is still a **shared secret typed by a
human**: a convincing phishing page asks for the six digits and the attacker
replays them in real time. The only factor that closes real-time phishing is
**public-key, origin-bound** authentication — WebAuthn / FIDO2, surfaced to users
as **passkeys**. The private key never leaves the authenticator (platform TPM,
Face/Touch ID, or a security key), the assertion is signed over a server-issued
**challenge**, and the browser binds it to the real site's origin — a phishing
site simply cannot produce a valid assertion. This is where the enterprise identity
story is going, and the driver, delonix-meet, will need it; the ceremony mechanics
are 100 % horizontal.

The forces:

- **Do not hand-roll CBOR/COSE/attestation.** WebAuthn is a dense binary protocol
  (CBOR attestation objects, COSE public keys, CTAP). Parsing it by hand is exactly
  the crypto-minefield ADR 0006 refused for JWTs — we delegate to the audited,
  mature **`webauthn-rs`**.
- **The challenge is one-time and short-lived.** Every ceremony turns on a fresh
  server-minted random challenge; the signed assertion is only valid for *that*
  challenge, once, before a short TTL expires. Replaying a captured assertion must
  fail because the challenge is already spent.
- **Origin / RP-ID binding is the anti-phishing property.** The assertion carries
  the origin the browser actually spoke to; the verifier must pin the expected
  `RP-ID` and origin, so a credential registered for the real site cannot be used
  from a look-alike. This is the property TOTP lacks.
- **A cloned authenticator must be detectable.** Each credential carries a
  monotonically increasing **signature counter**; if an assertion presents a
  counter at or below the stored value, the authenticator may have been cloned and
  the attempt must be refused.
- **It must coexist with the other factors.** A passkey is not always available
  (a borrowed device, a lost key). WebAuthn must compose with TOTP (ADR 0036) as a
  fallback, behind the same `Principal` and step-up seam — never a dead end.

## Decision

Add a new workspace member **`seiva-auth-webauthn`** — data-layer-free,
transport-free, wrapping **`webauthn-rs`** and composing with `seiva-identity`.

- **Registration ceremony** — `begin_registration(subject)` asks `webauthn-rs` for
  a `CreationChallengeResponse`, stores the matching registration state in the
  **challenge store** under a short TTL, and returns the challenge to the browser.
  `finish_registration(subject, credential)` verifies the attestation and persists
  a `StoredCredential { credential_id, public_key, sign_count, aaguid, created_at }`.
- **Authentication ceremony** — `begin_authentication(subject)` mints a
  `RequestChallengeResponse` (again TTL-stored); `finish_authentication(assertion)`
  verifies the signature against the stored public key, checks origin/RP-ID, and
  — critically — verifies the **sign-count has advanced**; a non-increasing counter
  is a possible clone and is **refused**. A success updates the stored counter and
  yields a `Principal` (or a step-up proof, ADR 0036).
- **`ChallengeStore`** (port) — holds in-flight ceremony state keyed by a nonce,
  each with a TTL; a challenge is **consumed once** (removed on finish) so it cannot
  be replayed. `seiva-testing` doubles it; a Redis adapter suits multi-pod (the
  browser may finish on a different pod than it began).
- **`CredentialStore`** (port) — the registered credentials per subject
  (`credential_id`, `public_key`, `sign_count`, `aaguid`). `seiva-testing` doubles
  it; a DORM-backed adapter lives behind the `dorm` feature.
- **`WebAuthnPolicy`** — per-org: which users may/must enrol a passkey, **user
  verification** requirement (presence vs. verified), whether **resident keys**
  (discoverable passkeys, usernameless login) are allowed, and the **attestation**
  conveyance (none by default; direct only where device provenance is required).

Signature verification is cheap asymmetric crypto; no runtime is linked into the
library; the Redis challenge-store adapter is an optional feature.

## Alternatives considered

- **Hand-roll WebAuthn (parse CBOR/COSE directly).** Rejected for the same reason
  ADR 0006 refused hand-rolled JWT verification: the attestation/COSE surface is a
  footgun minefield. `webauthn-rs` is audited and tracks the spec.
- **TOTP only, skip passkeys.** Rejected: TOTP is phishable in real time (the user
  reads the code into a fake page). Only origin-bound public-key auth closes that,
  and it is the direction enterprise identity is moving. We ship **both** and let
  the product pick per policy.
- **Ignore the signature counter.** Rejected: the counter is WebAuthn's built-in
  clone detector; dropping it discards a free integrity signal. A regressing
  counter blocks the attempt.
- **Store the challenge in a signed cookie instead of a server store.** Rejected:
  a server-side store with a TTL gives true one-time consumption and works across
  pods; a cookie is replayable until it expires and complicates multi-pod finish.
- **Fold WebAuthn into `seiva-auth-mfa`.** Rejected: WebAuthn pulls a heavy,
  distinct dependency (`webauthn-rs`) and a different ceremony/credential model. A
  sibling crate keeps each factor's dependencies and surface isolated, both behind
  the one `Principal`.

## Consequences

- **Performance.** Each ceremony is one **asymmetric signature verification** plus
  two small store touches (mint challenge, consume + update counter) — cheap crypto,
  bounded I/O. The crate links no runtime and is zero-cost when a service enrols no
  passkeys.
- **Security.** The challenge is **one-time with a TTL** (a captured assertion is
  spent), the verifier **pins Origin / RP-ID** (phishing-resistant by construction
  — the property TOTP lacks), a **regressing sign-count blocks** the attempt
  (clone detection), attestation is available where device provenance matters, and
  the private key never leaves the authenticator. Fail-closed throughout, consistent
  with ADR 0019.
- **Resilience.** The **challenge store is a port with a TTL**, so an abandoned
  ceremony self-expires and a multi-pod deployment can finish where it did not begin
  (Redis adapter); and WebAuthn **falls back to another factor** — TOTP (ADR 0036)
  — when a passkey is unavailable, so a lost device is never a lock-out. Both stores
  are ports, shared across single-process and multi-pod with different adapters.
- delonix-meet deletes its WebAuthn ceremony plumbing and keeps only its policy —
  which users enrol, its attestation stance, its user-verification requirement — as
  configuration.
- Together, ADRs 0035–0037 make Seiva a full first-party identity provider
  (issue + rotate sessions, TOTP, passkeys) behind the single `Principal` of ADR
  0006, not just a token *verifier*.

## Implementation status (2026-12-11)

Built and tested (`crates/seiva-auth-webauthn`):

- `Passkeys`: `begin_registration` / `finish_registration`, `begin_authentication` /
  `finish_authentication`, `list` and `remove`, over two ports, `ChallengeStore` and
  `CredentialStore`. The ceremony state is kept server-side under a random id with a
  TTL (5 minutes by default) and **taken** on finish, so a captured response cannot be
  replayed, and a failed finish spends the ceremony too. A registration finishes only
  for the subject it was begun for, and an authentication finishes only against that
  subject's own credentials, so a passkey removed between begin and finish is refused.
- The counter: `webauthn-rs` refuses an assertion whose counter does not advance,
  surfaced as `PasskeyError::PossibleClone`, and the refusal leaves the stored counter
  where it was. One exception, `webauthn-rs`'s own: an authenticator that reports 0 on
  every use (synced passkeys do) has no counter to compare and is let through; once a
  counter has moved past 0 it cannot go back.
- User verification is **required** on both ceremonies (the passkey ceremonies of
  `webauthn-rs`); presence alone is refused.
- In-memory doubles of both ports behind the crate's `testing` feature.
- Twelve tests drive both ceremonies against a **simulated authenticator** (a P-256
  key answering as a browser would, `fmt: none`), which `webauthn-rs` verifies as it
  would a real one: register and sign in with the counter moving forward, a stale or
  lower counter, a replayed response, an expired ceremony, another subject, the wrong
  ceremony kind, a look-alike origin, another key's signature, presence without
  verification, removal, and the exclusion of already registered authenticators.

Amendments to the decision:

- **Outside the workspace, not a member.** `webauthn-rs` 0.6 asks Rust 1.89, above the
  workspace MSRV (1.88), and is MPL-2.0. The crate is excluded like
  `seiva-llm-reqwest`, with its own lockfile and CI job (`auth-webauthn`), and
  `deny.toml` allows MPL-2.0 for the five WebAuthn crates only (`webauthn-rs`,
  `-core`, `-proto`, `webauthn-attestation-ca`, `crypto-glue`). MPL-2.0 is file-level
  copyleft and those crates stay unmodified dependencies, so nothing of the Seiva
  becomes MPL.
- **`StoredCredential` keeps the `webauthn-rs` `Passkey` whole** (public key, counter,
  algorithm) next to the credential id (base64url) and the subject, instead of copying
  its fields out, so the counter update is the library's.
- **The doubles live in the crate** (`testing` feature), not in `seiva-testing`, which
  would otherwise depend on `webauthn-rs`.
- **The crate does not mint the `Principal`.** `finish_authentication` returns
  `Authenticated { subject, credential_id, user_verified }`; the service turns it into
  a session or a step-up proof (ADR 0036), as it does for TOTP.

- **The ADR 0036 seam, both ends (2026-12-17).** `src/step_up.rs`, over a
  dependency on `seiva-auth-mfa` that can only run this way round: that crate is
  on the workspace MSRV and this one asks 1.89, so it cannot depend on this.
  Nothing of `webauthn-rs` crosses over — only `FactorKind`, `VerifiedElsewhere`
  and the `EnrolledFactor` port travel.
  - `verified(&Authenticated)` turns a finished assertion into what
    `StepUpChallenge::satisfied_by` reads, so a passkey mints the same step-up
    proof a code would — one that remembers it was a passkey. `user_verified` is
    **carried across, not hard-coded to `true`**: this crate requires user
    verification on both ceremonies, so a `false` cannot arrive today, and the day
    that is relaxed upstream the step-up refuses instead of accepting a touch.
  - `Passkeys` implements `EnrolledFactor`, so `Mfa::admit_across` counts a
    passkey as the second factor it is, and a subject whose only factor is a
    passkey is not sent off to enrol a weaker one.
  - **One text form, enforced on both sides.** A passkey is keyed by `Uuid`, a
    step-up challenge by `&str` compared exactly. `step_up_subject` is the single
    spelling — lower-case, hyphenated — and `is_enrolled` **refuses every other**,
    including the simple, braced and URN forms `Uuid::parse_str` accepts: a
    directory that found a credential under `A1B2…` for a challenge minted as
    `a1b2…` would be agreeing with a step-up that is about to refuse. The two
    crates disagree here, loudly, instead of at a step-up months later.
  - **Neither a malformed subject nor a store that is down reads as "not
    enrolled".** Both fail closed, and the subject is judged *before* the store is
    asked, which is measured by a counting double. Under a mandatory policy, "not
    enrolled" means "go and enrol something weaker", so an outage must not be able
    to say it.
  - Ten tests in `tests/mfa_seam.rs` drive the joint against hand-built
    assertions; two more in `tests/ceremonies.rs` drive it from a **real**
    ceremony, so what `finish_authentication` actually returns is what satisfies a
    step-up and what the directory counts. Eight probes, all eight killing between
    one and two tests.

For later, still in this ADR:

- the Redis `ChallengeStore` for a finish on another pod, and the DORM
  `CredentialStore` behind the `dorm` feature;
- `WebAuthnPolicy` per organisation (who may or must enrol, resident keys,
  attestation conveyance); until then the product holds that policy;
- the ADR 0036 seam, from this side. As of 2026-12-17 `seiva-auth-mfa` carries the
  vocabulary — `FactorKind`, `VerifiedElsewhere::passkey`,
  `StepUpChallenge::satisfied_by` and the `EnrolledFactor` directory read by
  `Mfa::admit_across` — so an `Authenticated` can become the same step-up proof a
  code produces, and a subject whose only factor is a passkey is admitted under a
  mandatory policy. Nothing here implements it yet: this crate does not depend on
  that one. It is the dependency that can exist (that crate is on the workspace
  MSRV), and it changes **this** crate's own lockfile, which the `auth-webauthn`
  job builds with `--locked`. The subject types differ, `Uuid` here and `&str`
  there, so the impl parses, and a subject that is not a UUID must be an error and
  not a quiet "not enrolled";
- the delonix-meet migration.
