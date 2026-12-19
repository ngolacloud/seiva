# ADR 0040 — The full OIDC login flow with automatic JWKS rotation (extends `seiva-identity`)

- Status: Accepted (2026-12-19; verification and the rotation seam are built, the fetch and the login leg are not — see "Implementation status")
- Date: 2026-11-23
- Deciders: NgolaCloud
- Follows: ADR 0006 (identity and authentication), ADR 0019 (fail-closed authorization), ADR 0038 (OAuth 2.1 authorization server)

## Context

`seiva-identity` verifies a bearer, but it does not **log a user in**. ADR 0006
deliberately drew the line: the `JwtAuthenticator` holds a `JwkSet` **by value**,
and "fetching it from the issuer's `jwks_uri` and rotating it is a separate
concern (a future refresh port), kept out so the crate stays network-free and
deterministically testable". That deferral is now the open gap. A static `JwkSet`
means that when an external IdP rotates its signing keys — which every IdP does,
on a schedule — every token signed by the new key is rejected until a human
re-injects the key set. In production that is an outage. The composition root was
left to solve it, and across products it is solved differently or not at all.

The driver needs more than verification: delonix-meet logs users in **through an
external IdP** (its Odoo SSO is the reference — a user's org and directory are
born from the first login). That is the full **OpenID Connect** relying-party
flow: discover the IdP, redirect to it, receive and validate an `id_token`, map
its claims to a `Principal`, and **just-in-time provision** the org/user on first
sight. The authorization-server *half* is ADR 0038; this ADR is the *relying
party* half and, critically, **closes the JWKS-rotation gap ADR 0006 left open**.

The forces:

- **JWKS rotation must be automatic and resilient.** The missing piece is a cache
  keyed by `kid` that refreshes on a schedule and on an unknown-`kid` miss — never
  a fetch per request (a latency and a DoS-amplification trap), never a static set
  that goes stale. When a key rolls, verification must keep working without a
  human.
- **Login is a ceremony, verification is a primitive.** The relying-party flow
  (discovery → authorize+PKCE → callback → `id_token` validation → claim mapping)
  is horizontal mechanism; *which* IdPs are trusted, *how* claims map to roles, and
  *what* org a new login joins are the product's policy.
- **JIT provisioning, fail-closed.** On a first valid login, the org and user are
  created from the verified claims (the Odoo-SSO pattern) — but only through a
  product-owned rule, never by trusting an unvalidated claim to grant tenancy.
- **Only asymmetric algorithms, same as ADR 0006.** RS256/ES256 only, never `HS*`
  or `none`; `iss`/`aud`/`exp`/`nbf` validated; `nonce` and `state` bind the
  round-trip; the JWKS is fetched over TLS from an **allowlisted** issuer (the SSRF
  concern ADR 0006 flagged for the wiring layer, now owned here).
- **Fail-closed when the JWKS is unavailable.** If a refresh fails *and* the
  token's `kid` is unknown, verification is **refused** — a stale-but-valid cached
  key may still serve, but an unknown key with a dead JWKS is never waved through.

## Decision

Extend **`seiva-identity`** with an OIDC relying-party flow and an automatic,
resilient JWKS cache — the `JwtAuthenticator` keeps working from a static set, and
a new layer adds fetch+rotation and the login ceremony on top.

- **Discovery** — a `DiscoveryClient` reads `/.well-known/openid-configuration`
  from an **allowlisted** issuer (TLS only), caching the `jwks_uri`, `authorization`
  and `token` endpoints; the document is cached, not re-fetched per login.
- **Automatic JWKS rotation (the gap closed)** — a `JwksCache` keyed by `kid` that:
  (a) refreshes on a TTL; (b) on a verification miss for an **unknown `kid`**,
  triggers a single bounded refresh (coalesced, so a burst is one fetch);
  (c) serves **stale-while-revalidate** when the issuer is briefly unreachable;
  (d) **fails closed** when the `kid` is unknown *and* the refresh fails. This
  replaces the by-value `JwkSet` of ADR 0006 with a live, self-healing key source —
  with a `JwksSource` port so tests inject a deterministic set and no network.
- **Authorization-code + PKCE login** — a `begin_login` that builds the authorize
  URL (with `state`, `nonce`, PKCE `code_challenge`) and a `complete_login` that
  handles the callback: verifies `state`, exchanges the code at the token endpoint,
  and validates the returned **`id_token`** (signature via the `JwksCache`,
  `iss`/`aud`/`exp`/`nbf`, and the `nonce` against the one minted at `begin_login`).
- **Claim → `Principal` mapping** — the validated `id_token`/`userinfo` claims map
  to the single `Principal { subject, tenant, permissions }` (ADR 0006) through a
  product-configured mapping (which claim is the subject, the tenant, the roles).
- **JIT provisioning** — a `ProvisioningHook` port the product implements: on a
  first-seen subject, it creates the org/user/directory entry (the Odoo-SSO "org
  born from first login" pattern) under the product's **org-entry rules** — the
  framework never grants tenancy from a raw claim.

The network client enters behind a feature; the `JwksSource`/`DiscoveryClient`/
`ProvisioningHook` are ports with in-memory doubles, so the login flow stays
unit-testable without a live IdP. `seiva-oauth` (ADR 0038) can itself be the IdP,
closing the loop for first-party SSO.

## Alternatives considered

- **Keep the static `JwkSet` and re-inject on rotation (status quo, ADR 0006).**
  Rejected: that is a scheduled outage waiting to happen — the IdP rotates, tokens
  fail, a human scrambles. Automatic rotation is table stakes for any real SSO.
- **Fetch the JWKS per request.** Rejected: it adds IdP latency to every call and
  turns the IdP into a single point of failure and a DoS amplifier. A `kid`-keyed
  cache with stale-while-revalidate is both faster and more resilient.
- **Refresh the cache but fail *open* when the JWKS is down.** Rejected outright:
  accepting a token whose key you cannot verify is the cardinal auth sin. Stale
  cached keys may serve; an unknown `kid` with a dead JWKS fails closed (ADR 0019).
- **Build the login flow in each product on top of `seiva-identity`'s verifier.**
  Rejected: that re-derives discovery, PKCE, `nonce`/`state` binding and — most
  dangerously — JWKS rotation per product, each subtly different. The whole point of
  ADR 0006 leaving a "future refresh port" was to land it here, once.

## Consequences

- **Performance.** The JWKS and discovery documents are **cached**, not fetched per
  request (closing ADR 0006's implicit cost); refreshes are coalesced so a key-roll
  burst is a single fetch; the hot verification path stays the in-memory
  `JwtAuthenticator`. Zero-cost for a service that does no SSO.
- **Security.** RS256/ES256 only (never `HS*`/`none`); `iss`/`aud`/`exp`/`nbf`,
  `nonce` and `state` all validated; the JWKS and discovery are fetched over **TLS**
  from an **allowlisted** issuer (the SSRF concern ADR 0006 deferred, now owned);
  JIT provisioning grants tenancy only through the product's org-entry rule, never a
  raw claim. Fail-closed throughout (ADR 0019).
- **Resilience.** JWKS rotation is **resilient**: TTL refresh + unknown-`kid`-miss
  refresh + **stale-while-revalidate** + bounded retry keep verification working
  across an IdP key roll with no human; and when the `kid` is unknown *and* the
  JWKS is unreachable, it **fails closed** rather than trusting an unverifiable
  token — turning ADR 0006's "accepted debt" into a self-healing key source.
- delonix-meet reuses the login flow and mounts its Odoo-SSO org-entry rules as the
  `ProvisioningHook` policy (org and directory born from the first login), deleting
  its hand-rolled discovery/rotation plumbing; every future Seiva platform gets
  resilient external SSO as a configuration, not a build.
- It does **not** turn Seiva into an IdP — that is ADR 0038's authorization server;
  this ADR is the **relying party** that consumes any OIDC IdP (including Seiva's
  own) and finally closes the JWKS-rotation gap ADR 0006 opened.

## Implementation status (measured 2026-12-16, correcting the 2026-12-15 entry)

**Token verification is wired end to end; discovery and the login leg are not.**
The 2026-12-15 entry made three claims that are wrong, each by naming something
absent that is in fact present. Recorded here rather than quietly fixed, because
the mistake has a shape worth remembering: a symbol search over the Decision's
own names, with no check of what the surrounding code already does.

| the 2026-12-15 entry said | measured |
| --- | --- |
| "no `JwkSet`" | `crates/seiva-identity/src/jwt.rs:20,65,77` — held by value, on purpose: the module stays network-free. Corrected 2026-12-19 from `:18,52,63`, which **this slice** invalidated: the `jwks: JwkSet` field at `:52` became `keys: Keys`, so the set is now held in the `Keys::Fixed(JwkSet)` arm (`:65`) and still taken by value by `new` (`:77`) |
| "does not rotate on `kid`" | `jwt.rs:174` reads the header `kid` and `:178-180` selects the key with `jwks.find(&kid)`, on either arm; an unknown `kid` is `InvalidToken`. Corrected 2026-12-19 from `:142-143`, which this slice invalidated too — those lines now hold `with_permission_claim` |
| "an external IdP cannot be wired without writing that code by hand" | it can, by exporting the IdP's JWKS to a file — see below |

### Built

- **`OidcConfig`** — `crates/seiva-server/src/lib.rs:230`, read from
  `SEIVA_OIDC_JWKS_FILE`, `SEIVA_OIDC_ISSUER` and `SEIVA_OIDC_AUDIENCE`, plus the
  optional tenant and permission claim names.
- **A partial trio fails the boot** (`resolve_oidc`, `:247`): set one of the
  three and the service refuses to start, so a typo cannot silently leave it
  unauthenticated. That is the property this ADR cares most about.
- **Wired at boot** — `build_authenticator` (`:462-479`), which `serve` calls at
  `:540` (corrected 2026-12-19: this read "wired at `serve` — `:465-472`", and
  `serve` itself starts at `:528`, so the lines named belonged to another
  function). It reads the JWKS file, builds
  `JwtAuthenticator::from_jwks_json(&jwks, issuer, audience)` and applies the
  claim names.
- **Per-`kid` key selection, `iss`/`aud`/`exp` validation** — `seiva-identity`.
- **`JwksCache`, `JwksSource` and the refresh policy (2026-12-19)** —
  `crates/seiva-identity/src/jwks.rs`. The cache holds the current set behind a
  read-mostly lock and `JwtAuthenticator::with_jwks_cache` makes a verifier read
  it per request, so **a refresh replaces the trusted keys under a running
  service**: the same token that fails before a rollover is picked up verifies
  after it, which is the test that says the seam is real rather than declared.
  Thirteen tests in the module and two in the verifier.
  - **An unknown `kid` is a nudge, not a fetch.** Anybody can post a token naming
    a key that does not exist; if each one provoked a request, a public endpoint
    would be an amplifier pointed at the identity provider, attacking it with the
    service's own address and credentials. `note_unknown_kid` records that one
    was seen and `refresh_if_due` asks the source at most once per
    `min_refresh_interval` (default five minutes), whoever asked and however
    often. A test floods it with ten thousand unknown `kid`s and measures one
    fetch.
  - **Nothing per-`kid` is remembered** — one flag and one instant — because a
    set keyed on an attacker-supplied string is unbounded memory with extra
    steps.
  - **Verification never waits on a fetch.** `authenticate` is synchronous and on
    the request path; a fetch there would hold a request open on an external
    service's latency, and under a flood hold all of them. A token whose key is
    not yet known is refused and the client's retry succeeds after the refresh:
    fail closed first, recover second.
  - **A failed fetch keeps the keys and does not start the window**, so a
    provider that is briefly unreachable does not log every caller out and the
    next attempt is not held back by a window meant for a flood.
  - **An idle set is refetched at `max_age`** (default an hour), so a rollover
    nobody reports is still picked up.
  - **The boot set counts as never fetched**, so the first refresh always asks:
    a set copied to a file by hand months ago is the one most likely to be stale.

So a Seiva service *does* accept an external IdP's tokens today, with no code
written: export the issuer's JWKS to a file and set three variables.

### Not built

- **Discovery.** No `DiscoveryClient`, no `/.well-known/openid-configuration`
  fetch, no `jwks_uri`. The operator copies the JWKS by hand, and a key rollover
  at the IdP breaks verification until someone copies it again.
- **Nothing fetches.** `JwksSource` is a port with a test double behind it and
  no HTTP implementation, so the keys still only change when an operator calls
  `install` or a product implements the port itself. The fetch belongs with
  discovery below, behind ADR 0045's egress guard — a `jwks_uri` read out of a
  discovery document is an address the service was *told* to dial.
- **Nothing in `seiva-server` holds a cache.** `serve` still builds the verifier
  from the JWKS file with `from_jwks_json`, so a deployment that wants rotation
  wires the cache itself today. The wiring arrives with the fetch; a cache with
  nothing to refresh it would be a knob that lies.
- **The authorization-code leg.** No `begin_login`/`complete_login`, no `state`,
  `nonce` or `code_challenge` handling, no `userinfo` call, no
  `ProvisioningHook`. Seiva verifies a token someone else obtained; it does not
  log a human in.

The status stays **Accepted** (2026-12-19): the design is the agreed direction.
The Decision is discovery plus the login leg. Neither is built, but the seam they
both need — a key set that can be replaced while requests are in flight, with a
policy that an unknown `kid` cannot turn into load on the identity provider — now
exists and is proved. What is missing is the thing that calls it.
