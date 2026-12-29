# ADR 0038 — `seiva-oauth`: an OAuth 2.1 authorization server (Seiva today only verifies JWTs)

- Status: Accepted (2026-12-16; built in part — see "Implementation status")
- Date: 2026-11-23
- Deciders: NgolaCloud
- Follows: ADR 0005 (object-level authorization / BOLA), ADR 0006 (identity and authentication), ADR 0019 (fail-closed authorization), ADR 0035 (rotating refresh tokens)

## Context

Seiva verifies tokens; it does not **mint** them. `seiva-identity` turns a bearer
into a `Principal` only from a cryptographically verified OIDC/JWT (RS256/ES256,
`iss`/`aud`/`exp`/`nbf` checked), and ADR 0006 states token *issuance* "stays out
of Seiva entirely (an IdP's job)". That was the right first cut: a framework
should not hand-roll an authorization server casually. But the driver forces the
question. delonix-meet exposes an **MCP** surface and a first-party web client,
and both need *first-party* tokens issued against the platform's own users,
clients and scopes — there is no external IdP that knows "this meeting-platform
tenant's seats and roles". Today that gap is filled by hand, per product, which
is exactly the shape the upstreaming principle says to lift once, correctly.

An authorization server is horizontal: *any* platform that has its own clients
(an MCP server, a SPA, a mobile app, a service-to-service integration) needs to
issue, scope, introspect and revoke tokens for them. The domain stays in the
product: *which* scopes exist and *what* each guards is policy; the OAuth
**ceremony** is mechanism.

The forces:

- **OAuth 2.1, not 2.0.** The obsolete footguns are removed by construction: no
  implicit flow, no password grant, **PKCE is mandatory** on every
  authorization-code exchange (public *and* confidential clients), exact-string
  redirect-URI matching. Shipping 2.0's optional-PKCE shape would re-import the
  vulnerabilities a reference framework must not.
- **Issuance is now a Seiva concern, verification already is.** The server mints
  its own JWTs (ES256/RS256) and publishes its own JWKS; `seiva-identity`
  verifies them with the code it already has (ADR 0006). One trust root, two
  halves.
- **Deny-by-default, everywhere.** Scopes are an allowlist per client; an
  unrequested or ungranted scope is absent, never implied (ADR 0005/0019).
  Authorization codes are short-lived, single-use, bound to the client and the
  PKCE challenge. A reused or expired code is refused.
- **Refresh is already solved.** ADR 0035 owns rotating, revocable, reuse-detecting
  refresh tokens; the token endpoint issues and rotates them through that crate
  rather than re-deriving the lifecycle.
- **Zero-cost when unused and DORM-free.** A service that issues no tokens links
  no authorization server. The client/consent/grant stores are behind ports, like
  every other Seiva persistence seam.

## Decision

Add a new workspace member **`seiva-oauth`** — a data-layer-free, feature-gated
OAuth **2.1** authorization server, composed at the root.

- **Authorization endpoint** — `GET /oauth/authorize`: validates `client_id`,
  the **exact-match** `redirect_uri`, the requested `scope` subset, `state` and
  (for OIDC, ADR 0040) `nonce`, requires a **PKCE** `code_challenge` +
  `code_challenge_method=S256`, renders a **consent screen**, and on approval
  issues a short-lived single-use **authorization code** bound to the client,
  redirect-URI and PKCE challenge.
- **Token endpoint** — `POST /oauth/token`: the `authorization_code` grant
  (verifying the PKCE `code_verifier`, the code's one-time use and binding) and
  the `refresh_token` grant (delegated to ADR 0035). It also supports the
  `client_credentials` grant for service-to-service callers. It **mints a JWT**
  access token (ES256/RS256) with the granted scopes and the subject/tenant
  claims `seiva-identity` already reads.
- **Client registry** — a `ClientStore` port over **confidential** (with a hashed
  client secret) and **public** (PKCE-only) clients, each carrying its exact
  redirect-URI allowlist and the scopes it may request. Dynamic registration is a
  later increment, not this cut.
- **Scopes as domain policy** — the product declares its scope catalogue; the
  server treats scopes as opaque allowlisted strings, deny-by-default, and stamps
  only the granted subset into the token.
- **Introspection + revocation** — `POST /oauth/introspect` (RFC 7662) answers
  active/scope/subject for opaque or reference tokens; `POST /oauth/revoke`
  (RFC 7009) revokes a refresh or access token, flowing through ADR 0035's store.
- **Own signing keys + JWKS** — a `SigningKeyStore` holds the current and previous
  signing keys; the server publishes `GET /oauth/jwks.json` with a stable `kid`
  per key, so verifiers (including `seiva-identity`, ADR 0040) rotate without
  downtime.

`tokio` enters with `default-features = false`; no runtime is linked into the
library. The stores are ports with in-memory doubles for tests and DORM-backed
adapters behind the `dorm` feature.

## Alternatives considered

- **Keep issuance out of Seiva (status quo, ADR 0006).** Rejected now, not then:
  the driver needs first-party tokens for its MCP and web clients, and "each
  product hand-rolls an authorization server" re-derives the most dangerous code
  in the stack per team. The trait seam ADR 0006 left open is exactly where this
  lands.
- **Implement OAuth 2.0 with optional PKCE.** Rejected: 2.0's implicit and
  password grants and optional PKCE are the removed-for-cause features. A
  reference framework ships 2.1's safe profile or nothing.
- **Opaque tokens + introspection only (no JWT issuance).** Rejected as the
  default: it forces a network round-trip per request and duplicates the verifier
  Seiva already owns. JWTs keep verification stateless (ADR 0006); introspection
  stays available for the opaque/reference case.
- **Fold the authorization server into `seiva-identity`.** Rejected: issuance has
  a client registry, a consent UI, signing-key custody and a revocation store —
  a different resource and failure model than stateless verification. A separate
  crate keeps `seiva-identity` network-free and testable.

## Consequences

- **Performance.** JWT access tokens are verified statelessly by `seiva-identity`
  (no per-request round-trip); the server's own JWKS is cacheable with a stable
  `kid`; introspection is reserved for opaque tokens. The crate links no runtime
  and is zero-cost when a service issues nothing.
- **Security.** PKCE is **mandatory** (S256) on every code exchange; redirect-URIs
  are **exact-string** matched; `state`/`nonce` bind the round-trip; confidential
  clients authenticate with a hashed secret; authorization codes are short-lived,
  single-use and challenge-bound; scopes are **deny-by-default** allowlists
  (ADR 0005/0019); no implicit/password grant exists. Fail-closed throughout.
- **Resilience.** Revocation and introspection give an operator a kill switch;
  signing-key rotation (current+previous `kid`) turns a key roll into a no-downtime
  operation; refresh rotation and reuse-detection are inherited from ADR 0035; a
  compromised client is contained to its own scopes and redirect-URIs.
- delonix-meet stops hand-rolling token issuance for its MCP and web clients and
  mounts its scope catalogue and consent copy as policy on top; the authorization
  server, built once and reviewed once, becomes the trust root that ADR 0040's
  SSO flow and the MCP surface both consume.
- It does **not** replace a full enterprise IdP (no user federation UI, no
  built-in directory): this is the first-party authorization server for a Seiva
  platform's own clients, with OIDC relying-party login (ADR 0040) covering
  external identity.

## Implementation status (measured 2026-12-16, replacing the 2026-12-15 entry)

**The client registry, PKCE, the single-use authorization code and the
`client_credentials` grant are built; the endpoints, the token minting and
everything downstream of them are not.** The crate `crates/seiva-oauth` is a
workspace member, transport-free and data-layer-free, with twenty-eight tests. The 2026-12-15 entry said nothing was built,
and it was right at the time.

Measured before writing, both ways: `ClientStore`, `SigningKeyStore`,
`code_challenge`, `AuthorizationCode` and `redirect_uri` returned **zero**, and
`pkce` returned zero files. The nine files that mention `oauth` are all the
**client** side (`seiva-kms` fetching Azure and GCP tokens with the
`client_credentials` grant) or a resource server (`seiva-mcp-server` publishing
`/.well-known/oauth-protected-resource`) — which is, incidentally, a consumer
waiting for this ADR.

### Built

- **`Client` / `ClientStore`** — confidential clients with a hashed secret and
  public clients that are PKCE-only, each with an **exact** redirect-URI
  allowlist and the scopes it may request. The secret is minted with 256 bits of
  OS entropy and stored as its SHA-256 digest; the doc says why that is SHA-256
  and not Argon2id, which stays `seiva-auth`'s job for credentials a human chose.
- **PKCE, `S256` only.** `plain` is refused, as OAuth 2.1 removed it. A
  `code_challenge` that is not 43 characters decoding to 32 bytes cannot be a
  SHA-256 digest and is refused as malformed. A `code_verifier` outside RFC
  7636's length or character set is refused **rather than hashed**, so a client
  cannot smuggle an arbitrary byte string into the comparison.
- **A single-use code bound to the client, the redirect URI and the challenge.**
  The store keeps the code's digest, never the code. `mark_redeemed` is
  documented as a conditional update whose affected-row count is checked, not a
  read followed by a write, and the redemption treats a lost race as reuse.
- **Two rules a caller cannot break.** `AuthorizeError::redirectable()` is
  `false` for exactly the two refusals that mean the redirect URI is not
  trustworthy — an unknown client and a URI that is not an exact match —
  because redirecting those makes the server an open redirector. And every
  client-facing redemption failure collapses to `invalid_grant` or
  `invalid_client`: the client is never told whether a code was unknown, expired
  or already spent.
- **Deny-by-default scopes.** A scope outside the client's allowlist is refused,
  naming the offending scopes to the operator while the client is told only
  `invalid_scope`. It is never silently dropped.
- **A code lifetime capped at ten minutes**, the maximum RFC 6749 allows: a
  caller asking for a day gets ten minutes.
- **The `client_credentials` grant** (RFC 6749 §4.4), which ADR 0048's gateway
  is waiting for. Three things are worth naming:
    - **It does not return a `Grant`.** A `Grant` carries a `subject` — the
      person who approved at a consent screen — and a machine grant has no
      person. Putting the `client_id` there would make every authorization check
      and every audit line downstream read a service as a user, which is what
      makes a service account's blast radius invisible. `ClientGrant` is a
      separate type with no `subject` and no `nonce`, and a probe that added a
      `subject` field does not compile.
    - **A public client and a wrong secret leave by the same door.** RFC 6749
      §4.4 restricts the grant to clients that can keep a secret; answering "that
      client is public" differently from "that secret is wrong" would tell an
      attacker which `client_id`s are public. Unknown client, public client and
      wrong secret are one variant, one message and one `invalid_client`.
    - **Deny by default, and never a silent narrowing.** A scope outside the
      registration is refused with the offending scopes named to the operator and
      only `invalid_scope` to the client; a request naming no scopes gets the
      registration, which is still an allowlist. A client whose registration
      grants nothing is refused loudly rather than handed a token that permits
      nothing.
- **In-memory doubles** behind the `testing` feature, with `mark_redeemed` under
  the same lock as the read.

### Not built

- **No endpoints and no consent screen.** `GET /oauth/authorize` and
  `POST /oauth/token` do not exist. `validate` and `issue_code` are the two halves
  the authorize endpoint needs, and `redeem` is what the token endpoint needs, but
  nothing serves them over HTTP and nothing renders consent.
- **No token is minted.** `redeem` returns a `Grant` — subject, tenant, scopes,
  client and nonce — and no JWT. There is no `SigningKeyStore`, no `kid`, no
  `GET /oauth/jwks.json`, so ADR 0040's verifier has nothing to rotate against yet.
- **No `refresh_token` grant, and ADR 0035's store cannot serve one as it
  stands.** Measured: `RefreshTokenRecord` carries `subject`, `tenant`, `device`,
  the expiries and the family — and **no `client_id` and no scopes**. RFC 6749
  §6 and §10.4 need both: the refresh token must be bound to the client it was
  issued to, or client B presents client A's refresh token and is served; and the
  grant may only narrow the originally granted scopes, which have to be recorded
  somewhere to be narrowed. The record models a **login session**, which is what
  ADR 0035 set out to model, not an OAuth grant. Three ways out, and **which one
  is the owner's call**: extend `RefreshTokenRecord` (a breaking change to
  `seiva-ports`, so the `semver-breaking` label and a major bump); keep the
  binding in a `seiva-oauth` port of its own, keyed on the family, leaving
  `seiva-identity` free of OAuth concerns; or reuse `device`, which the port
  documents as "an opaque device or session binding" and which would be a lie.
  **Nothing was wired in the meantime**, because a refresh grant that skipped the
  client binding would serve client B client A's session.
- **No introspection or revocation.** `POST /oauth/introspect` (RFC 7662) and
  `POST /oauth/revoke` (RFC 7009) do not exist.
- **No revocation cascade on reuse.** OAuth 2.1 says the server SHOULD revoke the
  tokens previously issued for a reused code. This slice detects and refuses;
  the cascade needs ADR 0035's store wired in, which is a later slice.
- **No persistent adapter.** The in-memory stores are the only implementations.

The status is **Accepted (2026-12-16; built in part — see "Implementation
status")**.

### Added on 2026-12-28

- **One exception to the exact match of a redirect URI**, as OAuth 2.1 and RFC 8252 (section
  7.3) ask. A public client that registered `http://127.0.0.1/…` or `http://[::1]/…` may use any
  port there, because a native application receives its port from the system. The scheme, the
  address, the path and the query still have to be equal. `localhost` is not included: a name can
  point elsewhere.
- **The owner chose where the refresh grant is bound: a port of `seiva::oauth` itself**, `RefreshGrantStore`,
  keyed on the family of the session. It keeps the client, the scopes and the code that opened the session.
  `identity` stays free of OAuth, and no published type changed.
- **Built, with the feature `oauth-server`:** `/oauth/authorize` with a consent page that the application can
  replace, `/oauth/token`, `/oauth/revoke` and `/oauth/jwks.json`. They mint ES256 tokens with
  `AccessTokenIssuer`. A code used twice ends the session it opened. `SqlxOAuthStore` keeps the clients, codes
  and grants. This replaces the first four items of "Not built", and the last two, except as said below.
- **Token exchange (RFC 8693) was added to the decision**, for a CI job that holds no secret of ours. The
  application says whom it trusts by issuer, audience and exact subject (`WorkloadTrust`).
- **The refresh tokens of OAuth have digests of their own.** The application's login may keep its sessions in
  the same store, and there a client could otherwise present its token and get every permission of the person.
- **Still not built:** introspection (RFC 7662), the revocation of an access token, a previous signing key
  beside the current one, the id token of OpenID Connect, and the metadata document (RFC 8414).
- **Accepted:** if the second use of a code arrives before the first one has stored its grant, the
  session is not ended. The second use is still refused.
