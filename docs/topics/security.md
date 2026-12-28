# Security

Seiva's posture is **secure by default** — mapped onto the OWASP **API Security
Top 10 (2023)**, the right checklist for an API-first framework. Security is enforced by construction (the type system and the layer
stack), not left to each team.

## Secure by default

Every service built on `router_with_modules` gets, with no configuration:

- **Deny-by-default authentication** ahead of every route (see
  [Authentication](authentication.md)) — the single most important control, not
  hand-rolled.
- **Function-level authorization** — each facade method's `#[requires("…")]` is
  enforced by `permission_guard` from the descriptor (OWASP API5).
- **Object-level authorization** — `Scoped<T>` makes cross-tenant/cross-owner
  access a **compile-time** concern, fail-closed by type (OWASP API1 / BOLA; see
  [Authorization](authorization.md) and [ADR 0005](../adr/0005-object-level-authorization-bola.md)).
- **Secure response headers** on *every* response — including short-circuited ones
  (a `429`, a `401`, a CORS preflight), because the header layer is outermost.
- **A rate limiter** (300 requests a minute per client) and optional CORS
  (same-origin unless you add origins).
- **A limit on refused credentials** — each one is a `WARN` in the log and counts against
  its address. After as many as the rate limit allows, that address gets a `429` and its
  credentials are not verified until the window ends.
- **Time and size limits** — 30 s until a response starts (`408`), 75 s for the request
  head, 1 MiB of body (`413`).
- **A correlation `request-id`** on every request/response.
- **Validated input** → RFC 9457 `422` (see [Validation](validation.md)), including
  fields the DTO does not declare.
- **Only JSON is read as JSON** — a write with a body whose `Content-Type` is not JSON, or is
  missing, gets a `415`. A browser can send those from another site without a CORS preflight.
  It is not a full defence against CSRF, and a write with no body is not checked: if you keep a
  credential in a cookie, make it `SameSite` too.
- **Improper-inventory protection (API9)** — `/openapi.json` lists *every* mounted
  facade via link-time discovery, so the documented surface matches the real one.

## The layer order matters

Outermost-first: `request_id` → `security_headers` → `authn` → rate limit → CORS →
timeout → body-size limit → route. Headers and request-id sit **outside** authn so a `401`
still carries them; authn sits **outside** the routes so it runs before each
route's guard. The rate limiter needs the tenant that authn finds, so authn counts the
credentials it refuses itself. And modules are merged **before** layering (`router_with_modules`) —
otherwise module routes would escape all of the above. See
[Middleware and layers](transport/middleware-layers.md).

## OWASP API Security Top 10 (2023) — posture

| | Control in Seiva |
| --- | --- |
| API1 Broken Object Level Auth | `Scoped<T>`, fail-closed by type |
| API2 Broken Authentication | `seiva::identity`, verified JWT/OIDC, deny-by-default, a limit on refused credentials; for passwords, `PasswordPolicy` and a login that does not say which accounts exist |
| API3 Broken Object Property Level Auth | DTOs are explicit wire types; an undeclared field is refused with `422` |
| API4 Unrestricted Resource Consumption | rate limit, timeouts, body limit, all on by default |
| API5 Broken Function Level Auth | `#[requires]` + `permission_guard` |
| API7 SSRF | `seiva::egress` checks every outbound call you route through it |
| API8 Security Misconfiguration | secure headers always on; AppEnv production guard, in force when `APP_ENV` is unset; the contract is not public in production |
| API9 Improper Inventory | `/openapi.json` from link-time facade discovery |

## Tuning it from the environment

`config.security` carries the posture, read from the environment: allowed origins,
the rate limit, the trusted proxy, the public docs and the request timeout. Behind a
reverse proxy, set `SEIVA_TRUST_FORWARDED_FOR=true`, or every client shares the
proxy's rate-limit budget. The names and defaults are in the
[settings reference](../reference/settings.md).

The limiter counts per process. To share one budget between replicas, build
the router with `router_with_modules_distributed` over the store in
`seiva::ratelimit` (feature `ratelimit-redis`). Refused credentials are then counted there
too. The login lockout has the same choice:
[Passwords](authentication.md#passwords).

## Beyond the request

- **Outbound calls** — a URL a user typed can point at your own network. Dial it
  through the guarded client: [Outbound HTTP & webhooks](outbound-http.md).
- **Secrets at rest** — `seiva::kms` encrypts them with keys held by Vault, a cloud KMS
  or a local file (ADR 0049).
- **Service to service** — mutual TLS, feature `mtls` of `seiva::server` (ADR 0047).
- **Audit** — `SqlxAuditSink` appends who changed what; `SqlxChainedAuditSink` also
  makes tampering show (ADR 0043).

Run the checklist before any PR touching `seiva::http`, `seiva::auth`,
`seiva::webhooks` or the CI security gate — see the `seiva-security-review` skill.

## Related

- [Authentication](authentication.md) · [Authorization](authorization.md)
- [ADR 0005 — BOLA](../adr/0005-object-level-authorization-bola.md) ·
  [ADR 0006 — Identity](../adr/0006-identity-and-authentication.md)

---

*Part of the [Seiva documentation](../index.md).*
