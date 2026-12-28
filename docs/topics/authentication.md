# Authentication

> Seiva's built-in **authentication system** — verification-first and
> transport-agnostic.

Rather than handing you OAuth2/JWT *primitives* and leaving the rest to you,
Seiva ships a **deny-by-default** identity layer that turns a bearer token
into a cryptographically verified `Principal` before any route's permission check
runs. The design is recorded in [ADR 0006](../adr/0006-identity-and-authentication.md).

## One `Principal`, one `Authenticator`

A single transport-free module, `seiva::identity`, owns the model so HTTP and MCP
cannot drift into incompatible auth:

```rust
pub struct Principal {
    pub subject: String,
    pub tenant: Option<String>,
    pub permissions: BTreeSet<String>,
}

pub trait Authenticator {
    fn authenticate(&self, bearer: &str) -> Result<Principal, AuthError>; // deny by default
}
```

- **`TokenAuthenticator`** — a static map, for dev and tests.
- **`ApiKeyAuthenticator`** — an opaque `X-API-Key`, for callers that are programs.
  Only the key's SHA-256 digest is kept.
- **`JwtAuthenticator`** — verifies an OIDC/JWT with the audited `jsonwebtoken`
  crate (on `aws_lc_rs`). Algorithms are an **allowlist of RS256 and ES256 only** — no
  HS\* shared secret, never `alg: none`. It validates `iss`, `aud`, `exp`, `nbf`
  against an injected `JwkSet`, and maps claims → `Principal` (`sub` → subject; a
  configurable tenant claim; permissions from a configurable claim, with
  space-delimited `scope` supported).

Key material is **injected, not fetched** here — the crate stays network-free and
deterministically testable. See [key rotation](#key-rotation) for replacing the
keys without a restart.

## How it behaves on the wire

Mounted ahead of the permission guard by `router_with_auth` /
`router_with_modules`:

| Request | Result |
| --- | --- |
| **No** bearer | treated as `anonymous()` — public routes serve, guarded routes `401` with `WWW-Authenticate` |
| **Invalid** bearer | `401` with `WWW-Authenticate`; after too many from one address, `429` ([security](security.md)) |
| **Valid** bearer | `Principal` from verified claims; the route's `#[requires(..)]` is checked |

## Wiring it in a service

`seiva::server` reads OIDC config from the environment and builds a
`JwtAuthenticator` from the JWKS file, mounting `authn` for you:

```
SEIVA_OIDC_JWKS_FILE=/etc/seiva/jwks.json
SEIVA_OIDC_ISSUER=https://id.example.com/
SEIVA_OIDC_AUDIENCE=my-api
# optional: SEIVA_OIDC_TENANT_CLAIM, SEIVA_OIDC_PERMISSION_CLAIM
```

A partial trio fails the boot (fail-closed). A generated `main` calls
`auth_from_config(&config)`, so setting the variables is all it takes.

## API keys

Add the `X-API-Key` path next to the bearer one in the composition root. It is
consulted first, and each key maps to its own `Principal`:

```rust
let keys = ApiKeyAuthenticator::new()
    .with_key(key, Principal::in_tenant("billing-job", "acme", ["orders.read"]));
let auth = auth_from_config(&config)?.with_api_key(Arc::new(keys));
```

`ApiKeyAuthenticator` is an in-memory map. To look keys up in your own store,
implement `Authenticator` over it.

## Without JWT

`seiva` with `default-features = false` and the feature `http` has the router and your own `Authenticator`,
and compiles no C code. `JwtAuthenticator`, `JwksCache` and `AccessTokenIssuer` are in the feature `jwt`,
which `server`, on by default, brings.

## Key rotation

The environment configuration reads the JWKS file **once, at startup**: after your
identity provider rotates its keys, restart the service with the new file. To
rotate without a restart, build the authenticator yourself over a `JwksCache`:

```rust
let auth = auth.with_jwks_cache(cache.clone());
// from a worker pass, with your own JwksSource doing the fetch:
let refreshed = cache.refresh_if_due(&source, SystemTime::now());
```

A token signed by an unknown key asks for a refresh, and `JwksPolicy` limits how
often one may happen. The first request with a new key is refused and its retry
succeeds. Fetch the key set through the [egress guard](outbound-http.md).

## Passwords

If your product keeps its own passwords, `seiva::auth` has the two checks:

```rust
// creating the account, in the `application`
PasswordPolicy::default().check(&password, &[&username])?;

// logging in; `stored` is `None` when no account has that username
let login = SharedLoginThrottle::new(store, tenant)
    .authenticate(&hashers, &username, &password, stored.as_deref())
    .await?;
```

- **`PasswordPolicy`** follows NIST SP 800-63B: 15 characters or more (8 with
  `with_second_factor()`), no rule about digits or symbols, and a refusal of common,
  repeated and sequential passwords, or nearly, and of the username. It knows a short list, not the
  leaked passwords; add yours with `refusing`. It is also in `seiva_core::password`, for
  an `application`.
- **`SharedLoginThrottle`** allows 10 attempts in 15 minutes for each username, counted
  in a store that every replica shares (feature `ratelimit-redis`). If the store does not
  answer, the login is refused. Pass the username written one way, such as lower case.
  Whoever knows a username can spend its attempts and keep its owner out: to avoid that,
  put the client's address in the key too, and keep a second, wider limit on the username.
  The hash runs on tokio's blocking threads, so a burst of logins does not stop other requests,
  and at most one for each CPU runs at a time, because each takes 19 MiB.
- **`authenticate_account`** is the same check for a single process, with the lockout of
  `LoginThrottle` in memory.

Both hash a password even when the account does not exist, so neither the answer nor its
time says which usernames do. `authenticate_account` still shows it in one case: a login
by the owner during an attack restarts that count. Keep that in your endpoint: answer every `BadCredentials`
alike.

## Signing other applications in (OAuth 2.1)

With the feature `oauth-server`, `seiva::oauth::OAuthServer` lets a CLI, another application or a CI job
get a token of your service. The tables are in `oauth_migrations()` and `refresh_token_migrations()`.

```rust
let store = Arc::new(SqlxOAuthStore::new(pool.clone()));
store.register(&Client::public("cli", "Acme CLI")
    .with_redirect_uri("http://127.0.0.1/callback").with_scope("notes.read")).await?;

let stores = OAuthStores {
    clients: store.clone(), codes: store.clone(), grants: store,
    sessions: Arc::new(SqlxRefreshTokenStore::new(pool)),
};
let oauth = OAuthServer::new(stores, issuer, Arc::new(MyAccounts))
    .trusting(Arc::new(TrustedWorkloads::default().trust(
        Arc::new(github),                        // a JwtAuthenticator: issuer and audience
        "repo:acme/shop:ref:refs/heads/main",    // the exact subject
        Principal::in_tenant("ci:shop", "acme", ["releases.create"]),
    )))
    .router();                                   // merge it beside the modules
```

| Route | What it does |
| --- | --- |
| `GET`, `POST /oauth/authorize` | Asks the person for consent, and sends the code to the client |
| `POST /oauth/token` | `authorization_code` with PKCE, `refresh_token`, `client_credentials` and token exchange (RFC 8693) |
| `POST /oauth/revoke` | Ends the session of a refresh token |
| `GET /oauth/jwks.json` | The keys that verify the tokens |

`MyAccounts` implements `Accounts`: who is signed in, where to sign in, and what a person may do with the
scopes. The last one is asked again at each refresh. Its `consent` replaces the page.

- **An access token cannot be revoked.** It ends by itself, after 15 minutes by default.
- **`sessions` may be the store of your own login.** Neither accepts a token of the other, and `revoke_all`
  ends both.
- **The consent page needs HTTPS**, because its cookie is `Secure`. Some browsers also accept `localhost`.
- **Behind the authentication of the service, a client sends its secret in the form.** That layer refuses
  `Authorization: Basic`. Outside of it the server accepts both, but then add the rate limit, the request
  timeout and the security headers to the router yourself.
- **Only a client without a redirect URI gets `client_credentials`.** The scopes of the others are what a person
  may approve. Register a service of its own for a machine.
- **Authorize by the `permissions` of the token, not by its `scope`.** The `scope` may still name a permission
  that the person lost.
- **The token of a CI job can be exchanged more than once** until it expires. Give the trust few permissions.

## Second factors, passkeys and provisioning

These crates are optional, and each one keeps the policy in your product:

| Crate | What it adds |
| --- | --- |
| `seiva::auth` | Argon2id password hashing, the [policy and the login check](#passwords) |
| `seiva::mfa` | TOTP codes, recovery codes and step-up |
| `seiva-passkeys` | Passkeys: registration and authentication ceremonies |
| `seiva::oauth` | An OAuth 2.1 [authorization server](#signing-other-applications-in-oauth-21); its endpoints come with `oauth-server` |
| `seiva::scim` | SCIM 2.0 `/Users` and `/Groups`, pushed by an identity provider (features `scim` and `http`) |

## Related

- [Sessions](sessions.md) — issuing and rotating your own tokens
- [Authorization](authorization.md) — object-level, fail-closed `Scoped<T>` (BOLA)
- [Security](security.md) — the wider secure-by-default posture
- [Configuration reference](../reference/settings.md) — the OIDC variables
- [ADR 0006 — Identity and authentication](../adr/0006-identity-and-authentication.md)

---

*Part of the [Seiva documentation](../index.md).*
