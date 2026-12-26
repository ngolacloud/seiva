# Sessions

Seiva services are **token-based** by default, not session-based — which is the
right default for an API.

## Prefer tokens

A request authenticates with a bearer token, verified per request into a
`Principal` ([Authentication](authentication.md)). No session store is consulted
per request — the token carries the identity and the service stays stateless, which is what lets it scale horizontally and deploy as
one binary with no sticky sessions.

## Issuing your own tokens

When another identity provider signs your users in, you only verify its tokens. When
your service **is** the identity provider, `seiva::identity` issues them: a short
access token (a signed JWT) and a refresh token that renews it.

```rust
let sessions = RefreshTokens::new(SqlxRefreshTokenStore::new(pool), clock, RefreshPolicy::default());
let issuer = AccessTokenIssuer::from_ec_pem(&pem, "https://id.example.com", "my-api")?;

// after the password (and any second factor) checked out:
let pair = sessions.issue("user-7", Some("acme"), Some("Ana's phone")).await?;
let access_token = issuer.mint(&pair, &["orders.read".to_owned()])?;

// when the access token expires, the client presents pair.refresh_token:
let pair = sessions.rotate(&presented).await?;
```

- **A refresh token works once.** `rotate` spends it and returns the next one.
  Presenting a spent token again means it leaked, so the whole session is revoked.
- **Defaults** (`RefreshPolicy`): 15 minutes for the access token, 14 days for the
  refresh token, 90 days for the session however often it is renewed.
- **Sign out** with `sessions.revoke(pair.family_id)`, or
  `sessions.revoke_all("user-7")` for every device. An access token already issued
  stays valid until it expires.
- **Publish the keys** with `issuer.jwks()`, so other services can verify the tokens;
  `issuer.authenticator()` verifies them in the same process.

`SqlxRefreshTokenStore` (in `seiva::persistence::sqlx`) keeps the sessions in Postgres, storing
only a hash of each token. Create its table with `refresh_token_migrations()`, and
delete ended sessions from time to time with `purge_ended(now)`. Tests use
`InMemoryRefreshTokenStore` from `seiva-core`.

## Long-lived connections

A WebSocket outlives the request that authenticated it.
`JwtAuthenticator::authenticate_until` returns the moment the token expires together
with the `Principal`, so the connection can close with the session. See
[Real-time](real-time.md).

## When you genuinely need session state

Some flows are stateful (a multi-step wizard, a shopping cart). Model that state as
**data** — a row your module owns, keyed by the `Principal`'s subject — through the
normal data layer, not a magic session object. Then it is migrated, queried and
authorized like any other data, and it survives a restart.

> Scope: Seiva has no cookie-session helper. A browser client that keeps its refresh
> token in a cookie sets and reads that cookie in your own handler.

## Related

- [Authentication](authentication.md) · [Configuration](configuration.md)
- [ADR 0035 — Rotating refresh tokens](../adr/0035-refresh-tokens.md)

---

*Part of the [Seiva documentation](../index.md).*
