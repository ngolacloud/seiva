# ADR 0059 — A development token: `seiva start` trusts a key of this checkout, and the server never learns there is a development mode

- Status: Accepted (2026-12-23; built — see "Implementation status")
- Date: 2026-12-23
- Deciders: NgolaCloud
- Follows: ADR 0006 (identity and authentication), ADR 0019 (fail-closed authorization)

## Context

Every route a facade guards denies by default, and a generated module guards all of its
routes. That is right in production and it is a wall on the first day: a new project
compiles, starts, and answers `401` to every call its author makes. To see one `200` they
had to run an identity provider, or remove the guard they had just been given.

Other frameworks solve this by generating registration and login. Seiva does not own
users: identity comes from an OIDC provider (ADR 0006), so there is no login to generate.

The forces:

- A developer must be able to call a guarded route within the first minutes, as a caller
  with some permissions or with none.
- Nothing that makes this easy may be reachable in production. A development switch in a
  server is one wrong environment variable away from an open service.
- The path exercised in development should be the real one: signature, issuer, audience,
  expiry, permission claim.

## Decision

**`seiva start` configures the server, through the ordinary `SEIVA_OIDC_*` variables, to
trust an ES256 key generated for this checkout, and `seiva token` prints a token signed
with it. The server has no code for this.**

1. **The key belongs to the checkout.** It is random, made on first use, stored in
   `target/seiva/dev-key.pem` and readable by its owner only. `target/` is already kept out
   of git and out of the image of every project, so no file of an existing project changes.
2. **`seiva start` hands over the public half,** as a key set file, with an issuer and an
   audience of its own.
3. **A configured provider wins, whole.** If any `SEIVA_OIDC_*` variable is set, `seiva
   start` adds nothing and `seiva token` refuses. Half a provider configuration still fails
   the boot, as it must.
4. **`seiva token` prints only the token on standard output,** so it fits in `$(...)`. It
   lasts 8 hours. By default it holds every permission the project's routes require, read
   from the contract; `--permission`, `--tenant` and `--subject` narrow the caller.

## Alternatives considered

- **A development mode in the server** (`APP_ENV=development` admits everyone, or a fixed
  token does). The simplest to build, and the one that ends in an incident: `APP_ENV`
  defaults to development, so a deployment that forgets it would be open.
- **A fixed key or token in the scaffold.** Every Seiva project in the world would trust
  the same secret, and it would be in git.
- **Generating users, registration and login.** It answers a different question, "how do
  my users sign in", and would make Seiva an owner of credentials against ADR 0006.
- **Documenting a local identity provider in a container.** Correct and heavy: a service,
  a realm and a client to configure before the first `200`. It stays available, because a
  configured provider wins.

## Consequences

- The first call works with
  `curl -H "Authorization: Bearer $(seiva token)" http://127.0.0.1:8080/v1/orders`, and a
  `403` can be seen on purpose with `--permission`.
- A deployed service does not accept these tokens: only `seiva start` names the key, and an
  image contains neither the key nor the CLI.
- Anyone who can read the developer's `target/` can sign for that developer's local
  server. That is the trust the source tree already has.
- `cargo clean` deletes the key. The next `seiva start` makes another, and a server that
  was already running refuses new tokens until it restarts.
- The CLI now links `seiva-identity`, and with it AWS-LC, a C library that adds about a
  minute to `cargo install seiva-cli`. Every generated project already compiles it, so it
  needs no tool the developer lacks.
- A composition root that does not build its authentication with `auth_from_config` ignores
  the variables, and `seiva token` does not help there.

## Implementation status (2026-12-23)

**Built.** In `crates/seiva-cli/src/dev_token.rs`. Its tests check a token with the server's own
verifier, that another project refuses it, and the permissions of the key file;
`crates/seiva-cli/tests/runtime.rs` checks the hand-over through the real binary, with and
without a configured provider. Measured on a generated project: `201` and `200` with the
token, `403` without the permission, `401` when tampered with, and `401` from the same
binary run without `seiva start`.
