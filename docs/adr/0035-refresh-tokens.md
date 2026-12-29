# ADR 0035 — Rotating, revocable refresh tokens with reuse detection

- Status: Accepted (2026-12-16; built in part — see "Implementation status")
- Date: 2026-11-23
- Deciders: NgolaCloud
- Follows: ADR 0006 (identity and authentication), ADR 0019 (fail-closed authorization)

## Context

Seiva verifies tokens, it does not **issue** them. `seiva-identity`'s
`JwtAuthenticator` turns a bearer into a `Principal` only from a cryptographically
verified OIDC/JWT (RS256/ES256, `iss`/`aud`/`exp` checked), and ADR 0006 keeps
token *issuance* "an IdP's job". That is right when an external IdP exists — but a
self-hosted platform like the driver, delonix-meet, **is** its own IdP: it logs a
user in with a password (ADR 0017) and must then hand out a session that survives
longer than a single short-lived access token without re-asking for the password.

A naive answer — one long-lived JWT — is the trap. A stateless JWT cannot be
revoked before it expires, so a long TTL means a stolen token is valid for days
with no server-side off switch, and a short TTL means the user re-authenticates
constantly. The industry answer is a **two-token split**: a short-lived access
token (minutes, stateless, the thing `JwtAuthenticator` already verifies) plus a
long-lived **refresh token** (days) that is revocable server-side and exchanged
for a fresh access token. delonix-meet builds this by hand today; it is 100 %
horizontal and belongs in the framework.

The forces:

- **Revocable by construction.** The value of the refresh token is that logout,
  a password change, or an admin "kill all sessions" actually *ends* access. That
  requires server-side state the access token deliberately does not have.
- **Never trust the token at rest.** The store holds a **hash** of the refresh
  token, never the plaintext — a leaked database must not yield usable sessions,
  exactly as passwords are never stored in the clear (ADR 0017).
- **One-time-use rotation.** Each exchange mints a new refresh token and retires
  the old one. A refresh token is a single-use coupon, not a reusable key, which
  shrinks the window a captured token is good for to one request.
- **Reuse is theft.** Rotation makes stolen tokens *detectable*: if an
  already-rotated token is presented again, either the legitimate client or an
  attacker is replaying a spent token — the whole **family** (session) is
  compromised and must be revoked at once (the OAuth refresh-token-reuse pattern).
- **Pluggable store, fail-closed.** The store is a port, like every other backend
  (ADR 0015/0030); any ambiguous lookup denies (ADR 0019), never grants.

## Decision

Add refresh-token issuance to **`seiva-identity`** (data-layer-free), composing
with the existing `Authenticator`/`JwtAuthenticator` rather than replacing them.

- **`RefreshToken`** — a high-entropy opaque secret (≥ 256 bits from `OsRng`),
  returned to the client **once** at mint time. Its server-side record carries a
  `family_id`, a `token_hash`, the `subject`/`tenant` it binds, `issued_at`,
  `expires_at`, an optional `device`/`session` binding, and a `rotated_at`/used
  marker. The plaintext is never persisted.
- **`RefreshTokenStore`** (port) — `insert`, `find_by_hash(hash) -> Option<Record>`,
  `mark_rotated(id, successor_id)`, `revoke_family(family_id)`. Lookup is **by hash**
  over an indexed column (SHA-256 of the presented secret), so verification is one
  indexed read, not a table scan. `seiva-testing` ships an in-memory double; a
  DORM-backed adapter lives behind the `dorm` feature.
- **`issue(subject, tenant, policy)`** — opens a new `family_id`, mints the first
  refresh token, and pairs it with a short-lived access JWT.
- **`rotate(presented)`** — the one-time-use exchange: hash the presented secret,
  look it up, and
  - **not found / expired** → reject (`401`), no state change;
  - **found but already rotated** → **reuse detected**: `revoke_family` the whole
    session and reject — this is the theft signal;
  - **found and live** → mark it rotated, mint a successor in the *same* family,
    and return a new access + refresh pair.
- **`revoke(family_id)`** / **`revoke_all(subject)`** — logout and "kill my
  sessions"; idempotent (revoking an already-revoked family is a no-op success).
- **`RefreshPolicy`** — per-org knobs: access-token TTL (minutes), refresh TTL
  (days), an absolute session lifetime cap, and whether rotation is mandatory.
  Revocation policy (e.g. revoke-all-on-password-change) is the product's to wire
  via the event bus (ADR 0021).

`tokio`/crypto enter with minimal features; no runtime is linked into the library.
The store adapters are optional features; local-only in-memory is the default.

## Alternatives considered

- **One long-lived JWT, no refresh.** Rejected: a stateless JWT cannot be revoked
  before `exp`, so a stolen token is valid for its whole lifetime with no server
  off switch — the exact failure a platform login must not ship.
- **A server-side session cookie (stateful opaque session) only.** Workable, but
  it discards the stateless, cache-free verification of the access JWT on every
  request. The two-token split keeps hot-path auth stateless (verify the JWT) and
  pays the store cost only at refresh time.
- **Store the refresh token in plaintext (or reversibly encrypted).** Rejected: a
  database leak would hand over live sessions. Hash-at-rest + lookup-by-hash gives
  the same O(1) match without a recoverable secret, mirroring password storage.
- **Rotate but do not detect reuse.** Rejected: rotation alone narrows the window
  but throws away its best signal. Treating a replayed spent token as theft and
  revoking the family is what turns rotation from hygiene into a detector.
- **Issue tokens in a new crate.** Rejected: issuance and verification are two
  halves of one identity story; keeping them in `seiva-identity` lets `issue`
  reuse the JWT signer and the `Principal` model directly.

## Consequences

- **Performance.** Verification stays stateless and cache-free (the access JWT is
  checked exactly as today); the store is touched only at `rotate`/`revoke`, and
  then as a single **hash-indexed** read. The crate links no runtime and is
  zero-cost for a service that uses an external IdP and never issues.
- **Security.** Refresh tokens are **hashed at rest** (a DB leak yields no usable
  session), **one-time-use** (a captured token is good for one request), and
  **reuse-detecting** (a replayed spent token revokes the whole family — the theft
  response). Revocation is server-side and real (logout/password-change/admin
  kill actually end access), and every ambiguous lookup denies — fail-closed,
  consistent with ADR 0019.
- **Resilience.** Revocation is **idempotent** (revoking an already-dead family
  succeeds), so retries and concurrent logout/kill paths converge; the store is a
  **port**, so a single process (in-memory) and a multi-pod deployment (shared
  backend) use the same logic with a different adapter; an absolute session cap
  bounds how long any family can live regardless of refresh traffic.
- delonix-meet deletes its hand-rolled refresh/rotation/reuse plumbing and keeps
  only its policy — which routes mint a session, its org TTLs, and the
  domain events that trigger `revoke_all` — as product configuration.
- Token *verification* against an external IdP (ADR 0006) is unchanged; this adds
  the **issuer** side for platforms that are their own IdP, behind the same
  `Principal`.

## Implementation status (measured 2026-12-16, replacing the 2026-12-15 entry)

**The refresh half is built; the access-token pairing and a persistent store are
not.** `crates/seiva-identity/src/refresh.rs` (381 lines) over a port in
`crates/seiva-ports`, with eleven tests. The 2026-12-15 entry said nothing was
built, and it was right at the time: this entry replaces it rather than amends it.

### Built

- **`RefreshTokenRecord` + `RefreshTokenStore`** — the port, in `seiva-ports`
  beside the other store ports. Lookup is `find_by_hash` over the lowercase-hex
  SHA-256, so the plaintext secret is in no column and verification is one
  indexed read. `mark_rotated` is documented as the step an adapter must apply
  atomically against a concurrent `find_by_hash`.
- **`RefreshTokens::issue`** — opens a family, mints a 256-bit secret from the
  OS CSPRNG (`getrandom`, not a seeded generator), returns it once.
- **`rotate`** — one-time use with reuse detection. A spent token presented a
  second time revokes the whole family, successor included; a test asserts the
  victim's live token dies with it, because that is the correct answer when you
  cannot tell thief from victim.
- **`revoke` / `revoke_all`** — logout and sign-out-everywhere, idempotent: a
  second call reports `0` changed and is still a success.
- **`RefreshPolicy`** — access TTL, refresh TTL, an absolute session cap and
  `rotation_mandatory`. A token's expiry is clamped to the cap, so an endlessly
  rotated session cannot outlive it.
- **`InMemoryRefreshTokenStore`** in `seiva-testing`, joining the other doubles.

A design defect surfaced while testing and is fixed here: with the expiry clamped
to the session cap, both fire at the same instant, so whichever check runs first
is the only reason a caller ever sees. `SessionExpired` was unreachable. The cap
is now read **before** the token's own expiry, because "authenticate again" is the
actionable answer and "rotate again" is not.

### Not built

- **The access token is not minted here** *(built 2026-12-22, see below)*. This crate verifies JWTs and holds no
  signing key, so `IssuedPair` carries `access_expires_at` and the caller mints
  the token with its own signer. The Decision's "pairs it with a short-lived
  access JWT" is therefore half kept.
- **No persistent adapter** *(built 2026-12-22, see below)*. The in-memory double is the only implementation; the
  DORM-backed store behind a `dorm` feature that the Decision names does not
  exist, so nothing survives a restart yet.
- **No transport.** No HTTP route, no `seiva-http` wiring, no CLI surface: a
  product must call `RefreshTokens` itself.
- **The record models a login session, not an OAuth grant.**
  `RefreshTokenRecord` carries `subject`, `tenant`, `device`, the expiries and
  the family, and **no `client_id` and no scopes** — which is right for the thing
  this Decision set out to build and is why ADR 0038's `refresh_token` grant
  cannot be wired onto it as it stands: RFC 6749 §10.4 needs the token bound to
  the client it was issued to, and OAuth 2.1 needs the originally granted scopes
  to narrow against. See ADR 0038's implementation status for the three ways out
  and for the one decision that belongs to the owner.

The status is **Accepted (2026-12-16; built in part — see "Implementation
status")**.

### Added on 2026-12-22

- **`AccessTokenIssuer`** (`crates/seiva-identity/src/issuer.rs`) signs the access
  token of an `IssuedPair` with ES256 and publishes the matching JWKS, which
  `JwtAuthenticator` verifies. The key id is the key's RFC 7638 thumbprint. It holds
  one key: publishing the old and the new key together during a rotation is not built.
- **`SqlxRefreshTokenStore`** (`seiva-data-sqlx`) keeps sessions in Postgres. It is
  sqlx and not the DORM store the Decision names, for the reasons recorded in ADR
  0034. It works outside the ambient transaction, so a detected reuse is revoked even
  though the request that revealed it fails.
- **Correction: one-time use did not hold under concurrency.** `rotate` read the token
  as live and then marked it spent, and `mark_rotated` returned nothing, so two
  requests presenting one token at the same moment could both receive a successor and
  the theft signal stayed silent. The port method is now `rotate(id, successor) ->
  bool`: it spends the token and stores the successor as one step, and the caller that
  did not win is treated as a reuse. The same step closes a second gap, a logout that
  ran beside a rotation and missed the successor. Both are tested against Postgres.
- **Consequence for clients.** Two tabs refreshing with one token at the same moment
  look like a theft and end the session. A client must share one refresh between its
  tabs.

Still not built: HTTP routes, a CLI surface, and the `client_id` and scopes that ADR
0038's grant needs.

### Added on 2026-12-28

- **`RefreshPolicy::retry_window`, zero by default.** A client whose response was lost holds
  only the spent token, and its retry ended the session. Inside the window, and while the
  successor is unused, the retry is accepted: the successor is revoked and another takes its
  place (`RefreshTokenStore::replace_unused`, one atomic step). `IssuedPair::retried` tells the
  caller, for its audit.
- **What it costs.** A thief who presents the token inside the window, before its owner uses the
  successor, is noticed only when the owner next refreshes: a replaced successor that somebody
  holds is a reuse, and ends the session. The window counts from the first rotation, and
  retries do not move it.
- A store that does not implement the new method treats every second use as a theft, as before.
