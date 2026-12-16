# seiva-oauth

An OAuth 2.1 authorization server for the Delonix Seiva framework (ADR 0038).

Transport-free (no HTTP types) and data-layer-free.

- [`Client`] / [`ClientStore`] — the registry: confidential clients with a hashed
  secret, public clients that are PKCE-only, each with an **exact** redirect-URI
  allowlist and the scopes it may request.
- [`PkceChallenge`] — `S256` only, as OAuth 2.1 requires. `plain` is refused.
- [`AuthorizationServer`] — validates an authorization request, issues a
  short-lived **single-use** code bound to the client, the redirect URI and the
  PKCE challenge, and redeems it against the `code_verifier`.

Two rules this crate will not let a caller break:

1. **An unknown `client_id` or a redirect URI that is not an exact match never
   redirects.** Redirecting an error to an unvalidated URI is what turns an
   authorization server into an open redirector; those two errors are answered on
   the server's own page.
2. **A code is spent once.** A second redemption is reported as reuse, not as a
   plain failure, because it means the code leaked.

See `docs/adr/0038-oauth-authz-server.md`.
